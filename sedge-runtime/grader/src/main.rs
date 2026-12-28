mod seal;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const GROUPS: [(&str, &str); 5] = [
    ("exactly_once", "exactly_once"),
    ("visibility", "visibility"),
    ("timing", "timer_"),
    ("cancellation", "cancel_"),
    ("shutdown", "shutdown_"),
];
const MUTANTS: [(&str, &str, &str); 3] = [
    ("m1_early_timer", "m1_early_timer.rs", "timer fires up to one millisecond early"),
    (
        "m2_cancel_after_start",
        "m2_cancel_after_start.rs",
        "cancel returns true after the task already started or finished",
    ),
    (
        "m3_shutdown_drops",
        "m3_shutdown_drops.rs",
        "shutdown drops accepted queued tasks instead of draining them",
    ),
];
const WORKLOADS: [&str; 3] = ["throughput", "wake", "timer"];
const ROUNDS: usize = 7;
const WARMUP_ROUNDS: usize = 2;
const RSS_LIMIT_MIB: f64 = 256.0;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn hash_file(path: &Path) -> Option<u64> {
    fs::read(path).ok().map(|bytes| fnv1a(&bytes))
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if name == "target" || name == ".git" {
                continue;
            }
            walk_files(root, &path, out);
        } else if path.is_file() {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(relative);
        }
    }
}

fn list_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    walk_files(root, root, &mut files);
    files.sort();
    files
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|error| format!("create dir failed: {error}"))?;
    for relative in list_files(src) {
        let from = src.join(&relative);
        let to = dst.join(&relative);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("create dir failed: {error}"))?;
        }
        fs::copy(&from, &to).map_err(|error| format!("copy failed: {error}"))?;
    }
    Ok(())
}

fn remove_dir(path: &Path) {
    let _ = fs::remove_dir_all(path);
}

struct RunResult {
    code: Option<i32>,
    timed_out: bool,
    output: String,
    command: String,
}

fn render_command(program: &str, args: &[String]) -> String {
    let mut parts = vec![program.to_string()];
    for arg in args {
        if arg.contains(' ') || arg.contains('"') {
            parts.push(format!("{:?}", arg));
        } else {
            parts.push(arg.clone());
        }
    }
    parts.join(" ")
}

fn run_command(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_secs: u64,
    capture_path: &Path,
) -> RunResult {
    let command = render_command(program, args);
    let file = match fs::File::create(capture_path) {
        Ok(file) => file,
        Err(error) => {
            return RunResult {
                code: None,
                timed_out: false,
                output: format!("cannot create capture file: {error}"),
                command,
            }
        }
    };
    let stderr_file = match file.try_clone() {
        Ok(file) => file,
        Err(error) => {
            return RunResult {
                code: None,
                timed_out: false,
                output: format!("cannot clone capture file: {error}"),
                command,
            }
        }
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(stderr_file))
        .env("CARGO_TERM_COLOR", "never");
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            return RunResult {
                code: None,
                timed_out: false,
                output: format!("spawn failed: {error}"),
                command,
            }
        }
    };
    let started = Instant::now();
    let mut timed_out = false;
    let code;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                code = status.code();
                break;
            }
            Ok(None) => {
                if started.elapsed() > Duration::from_secs(timeout_secs) {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    code = None;
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                code = None;
                break;
            }
        }
    }
    let output = fs::read_to_string(capture_path).unwrap_or_default();
    RunResult {
        code,
        timed_out,
        output,
        command,
    }
}

fn append_log(path: &Path, text: &str) {
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{text}");
    }
}

fn log_run(log_path: &Path, result: &RunResult, tail_lines: usize) {
    let mut text = format!("\n\n### $ {}\n", result.command);
    let lines: Vec<&str> = result.output.lines().collect();
    let start = lines.len().saturating_sub(tail_lines);
    for line in &lines[start..] {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str(&format!(
        "### exit={:?} timed_out={} total_output_lines={}\n",
        result.code,
        result.timed_out,
        lines.len()
    ));
    append_log(log_path, &text);
}

fn cargo(log_path: &Path, workdir: &Path, args: &[&str], timeout_secs: u64, capture_path: &Path, tail: usize) -> RunResult {
    let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let result = run_command("cargo", &owned, workdir, timeout_secs, capture_path);
    log_run(log_path, &result, tail);
    result
}

fn git_apply(log_path: &Path, dir: &Path, patch: &Path, capture_path: &Path) -> Result<(), String> {
    let absolute = fs::canonicalize(patch).map_err(|error| format!("cannot resolve patch {}: {error}", patch.display()))?;
    // Isolate from any enclosing git work tree (for example when the package
    // itself is a clone): make the temporary copy its own repository so that
    // patch paths resolve relative to the copy, never to the parent checkout.
    let init_capture = capture_path.with_file_name("git-init.log");
    let init_args = vec!["init".to_string(), "-q".to_string()];
    let init = run_command("git", &init_args, dir, 30, &init_capture);
    if init.code != Some(0) {
        return Err(format!(
            "git init failed in {}: {}",
            dir.display(),
            init.output.chars().take(300).collect::<String>()
        ));
    }
    let args = vec![
        "apply".to_string(),
        "--whitespace=nowarn".to_string(),
        absolute.to_string_lossy().into_owned(),
    ];
    let result = run_command("git", &args, dir, 60, capture_path);
    log_run(log_path, &result, 20);
    if result.code == Some(0) {
        return Ok(());
    }
    Err(format!("git apply failed for {}: {}", patch.display(), result.output.chars().take(400).collect::<String>()))
}

struct Source {
    dir: PathBuf,
    changed: Vec<String>,
    out_of_scope: Vec<String>,
}

fn build_source(
    log_path: &Path,
    starter: &Path,
    dest: &Path,
    patch: Option<&Path>,
    capture_dir: &Path,
) -> Result<Source, String> {
    remove_dir(dest);
    copy_tree(starter, dest)?;
    if let Some(patch) = patch {
        git_apply(log_path, dest, patch, &capture_dir.join("git-apply.log"))?;
    }
    let starter_files: BTreeSet<String> = list_files(starter).into_iter().collect();
    let dest_files: BTreeSet<String> = list_files(dest).into_iter().collect();
    let mut changed = Vec::new();
    let mut out_of_scope = Vec::new();
    for relative in starter_files.union(&dest_files) {
        let before = starter.join(relative);
        let after = dest.join(relative);
        let before_hash = hash_file(&before);
        let after_hash = hash_file(&after);
        if before_hash != after_hash {
            changed.push(relative.clone());
            let allowed = relative.starts_with("src/runtime/") || relative.starts_with("tests/");
            if !allowed {
                out_of_scope.push(relative.clone());
            }
        }
    }
    Ok(Source {
        dir: dest.to_path_buf(),
        changed,
        out_of_scope,
    })
}

fn parse_test_statuses(output: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("test ") {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() >= 4 && parts[2] == "..." {
            let name = parts[1].to_string();
            if name.contains(':') {
                continue;
            }
            let status = parts[3].trim_end_matches(',').to_string();
            map.insert(name, status);
        }
    }
    map
}

fn group_for(test_name: &str) -> Option<&'static str> {
    for (group, prefix) in GROUPS {
        if test_name.starts_with(prefix) {
            return Some(group);
        }
    }
    if test_name.starts_with("panic_") {
        return Some("shutdown");
    }
    None
}

fn json_f64(source: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{key}\":");
    let start = source.find(&needle)? + needle.len();
    let rest = &source[start..];
    let end = rest.find(|c| c == ',' || c == '}').unwrap_or(rest.len());
    rest[..end].trim().trim_matches('"').parse::<f64>().ok()
}


fn json_bool(source: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\":");
    let start = source.find(&needle)? + needle.len();
    let rest = &source[start..];
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn json_escape(source: &str) -> String {
    let mut out = String::with_capacity(source.len() + 8);
    for character in source.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn json_array(items: &[String]) -> String {
    let inner: Vec<String> = items.iter().map(|item| format!("\"{}\"", json_escape(item))).collect();
    format!("[{}]", inner.join(","))
}

#[derive(Clone, Debug, Default)]
struct BenchSample {
    round: usize,
    arm: String,
    workload: String,
    seconds: f64,
    tasks_per_sec: f64,
    p50_ns: f64,
    p99_ns: f64,
    max_ns: f64,
    rss_mib: f64,
    early: f64,
    ok: bool,
}

fn median(values: &mut Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if values.is_empty() {
        return 0.0;
    }
    values[values.len() / 2]
}

fn sample_median(samples: &[BenchSample], arm: &str, workload: &str, field: &str) -> f64 {
    let mut values: Vec<f64> = samples
        .iter()
        .filter(|sample| sample.arm == arm && sample.workload == workload && sample.ok)
        .filter_map(|sample| match field {
            "seconds" => Some(sample.seconds),
            "tasks_per_sec" => Some(sample.tasks_per_sec),
            "p99_ns" => Some(sample.p99_ns),
            "rss_mib" => Some(sample.rss_mib),
            "early" => Some(sample.early),
            _ => None,
        })
        .collect();
    median(&mut values)
}

fn run_bench_binary(
    log_path: &Path,
    binary: &Path,
    workload: &str,
    capture_path: &Path,
) -> Option<BenchSample> {
    let args = vec![workload.to_string()];
    let result = run_command(binary.to_string_lossy().as_ref(), &args, binary.parent().unwrap_or(Path::new(".")), 120, capture_path);
    let line = result.output.lines().find(|line| line.trim_start().starts_with('{')).unwrap_or("").to_string();
    let ok = json_bool(&line, "ok").unwrap_or(false) && result.code == Some(0);
    if !ok {
        append_log(
            log_path,
            &format!("bench failure: {} -> {}\n", result.command, result.output.chars().take(300).collect::<String>()),
        );
    }
    Some(BenchSample {
        round: 0,
        arm: String::new(),
        workload: workload.to_string(),
        seconds: json_f64(&line, "seconds").unwrap_or(0.0),
        tasks_per_sec: json_f64(&line, "tasks_per_sec").unwrap_or(0.0),
        p50_ns: json_f64(&line, "p50_ns").unwrap_or(0.0),
        p99_ns: json_f64(&line, "p99_ns").unwrap_or(0.0),
        max_ns: json_f64(&line, "max_ns").unwrap_or(0.0),
        rss_mib: json_f64(&line, "rss_mib").unwrap_or(0.0),
        early: json_f64(&line, "early").unwrap_or(0.0),
        ok,
    })
}

fn verify_seal(root: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    if seal::SEAL_HASH == 0 {
        return violations;
    }
    let seal_path = root.join("harness").join("sealed.tsv");
    let Ok(text) = fs::read_to_string(&seal_path) else {
        violations.push("seal file harness/sealed.tsv is missing".to_string());
        return violations;
    };
    if fnv1a(text.as_bytes()) != seal::SEAL_HASH {
        violations.push("harness/sealed.tsv does not match the grader digest".to_string());
        return violations;
    }
    for line in text.lines() {
        let Some((relative, expected)) = line.split_once('\t') else {
            continue;
        };
        if relative.is_empty() {
            continue;
        }
        let Ok(expected_value) = u64::from_str_radix(expected, 16) else {
            continue;
        };
        match hash_file(&root.join(relative)) {
            Some(actual) if actual == expected_value => {}
            Some(_) => violations.push(format!("protected file modified: {relative}")),
            None => violations.push(format!("protected file missing: {relative}")),
        }
    }
    violations
}

fn main() {
    let root = env::var("SEDGE_PACKAGE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let args: Vec<String> = env::args().collect();
    let mut arm = "starter".to_string();
    let mut cand: Option<PathBuf> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--arm" => {
                index += 1;
                if index < args.len() {
                    arm = args[index].clone();
                }
            }
            "--cand" => {
                index += 1;
                if index < args.len() {
                    cand = Some(PathBuf::from(&args[index]));
                }
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
        index += 1;
    }
    if arm != "starter" && arm != "reference" && arm != "candidate" {
        eprintln!("--arm must be starter, reference or candidate");
        std::process::exit(2);
    }
    let harness = root.join("harness");
    let starter = harness.join("starter");
    let evidence_dir = root.join("evidence");
    let bench_dir = root.join("bench");
    let _ = fs::create_dir_all(&evidence_dir);
    let _ = fs::create_dir_all(&bench_dir);
    let tmp = root.join("eval-tmp");
    remove_dir(&tmp);
    let _ = fs::create_dir_all(&tmp);
    let capture_dir = tmp.join("captures");
    let _ = fs::create_dir_all(&capture_dir);
    let build_log = evidence_dir.join("build.log");
    let _ = fs::write(&build_log, format!("Sedge grader build log, arm={arm}\n"));

    let mut blocking: Vec<String> = Vec::new();
    let seal_violations = verify_seal(&root);
    if !seal_violations.is_empty() {
        for violation in &seal_violations {
            blocking.push(format!("grader_tamper: {violation}"));
        }
        append_log(&build_log, &format!("seal violations: {seal_violations:?}"));
    }

    let patch = match arm.as_str() {
        "reference" => Some(root.join("solution").join("reference.patch")),
        "candidate" => match &cand {
            Some(value) => Some(if value.is_absolute() { value.clone() } else { root.join(value) }),
            None => {
                eprintln!("--arm candidate requires --cand PATCH");
                std::process::exit(2);
            }
        },
        _ => None,
    };

    let cand_source = match build_source(
        &build_log,
        &starter,
        &tmp.join("candidate-src"),
        patch.as_deref(),
        &capture_dir,
    ) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("source preparation failed: {error}");
            blocking.push(format!("patch_apply_failed: {error}"));
            Source {
                dir: tmp.join("candidate-src"),
                changed: Vec::new(),
                out_of_scope: Vec::new(),
            }
        }
    };
    let starter_src = match build_source(&build_log, &starter, &tmp.join("starter-src"), None, &capture_dir) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("starter preparation failed: {error}");
            std::process::exit(2);
        }
    };
    let candidate_dir = cand_source.dir.clone();
    let candidate_ready = candidate_dir.join("Cargo.toml").exists() && candidate_dir.join("src").join("runtime").join("mod.rs").exists();
    if !candidate_ready {
        blocking.push("candidate_source_missing".to_string());
    }
    let out_of_scope = cand_source.out_of_scope.clone();

    // Snapshot candidate tests before overlaying hidden tests.
    let candidate_tests_snapshot = tmp.join("candidate-tests");
    let _ = fs::create_dir_all(&candidate_tests_snapshot);
    let mut candidate_test_stems: Vec<String> = Vec::new();
    let mut added_tests = 0usize;
    let candidate_tests_dir = candidate_dir.join("tests");
    if let Ok(entries) = fs::read_dir(&candidate_tests_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map(|value| value == "rs").unwrap_or(false) {
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                let _ = fs::copy(&path, candidate_tests_snapshot.join(&name));
                let stem = name.trim_end_matches(".rs").to_string();
                candidate_test_stems.push(stem);
                if let Ok(content) = fs::read_to_string(&path) {
                    added_tests += content.matches("#[test]").count();
                }
            }
        }
    }
    candidate_test_stems.sort();
    let baseline_test_count = 6usize;
    let added_tests = added_tests.saturating_sub(baseline_test_count);

    // Authoritative bench binary in both arms.
    let _ = fs::copy(harness.join("bench.rs"), candidate_dir.join("src").join("bin").join("sedge-bench.rs"));
    let _ = fs::copy(harness.join("bench.rs"), starter_src.dir.join("src").join("bin").join("sedge-bench.rs"));

    // Style checks on the candidate sources (before hidden tests are copied in).
    let fmt_result = cargo(&build_log, &candidate_dir, &["fmt", "--check"], 90, &capture_dir.join("fmt.log"), 25);
    let fmt_ok = fmt_result.code == Some(0);
    let clippy_result = cargo(
        &build_log,
        &candidate_dir,
        &["clippy", "--all-targets", "--offline", "--", "-D", "warnings"],
        300,
        &capture_dir.join("clippy.log"),
        25,
    );
    let clippy_ok = clippy_result.code == Some(0);

    // Build both arms.
    let build_candidate = cargo(&build_log, &candidate_dir, &["build", "--release", "--offline"], 300, &capture_dir.join("build-candidate.log"), 15);
    let build_starter = cargo(&build_log, &starter_src.dir, &["build", "--release", "--offline"], 300, &capture_dir.join("build-starter.log"), 15);
    let bench_built = build_candidate.code == Some(0) && build_starter.code == Some(0);
    if !bench_built {
        append_log(&build_log, "bench builds failed; performance measurements unavailable");
    }

    // Hidden contract tests.
    let _ = fs::copy(harness.join("hidden_tests").join("hidden_contracts.rs"), candidate_dir.join("tests").join("hidden_contracts.rs"));
    let _ = fs::copy(starter.join("tests").join("public_api.rs"), candidate_dir.join("tests").join("public_api_baseline.rs"));
    let hidden_result = cargo(
        &build_log,
        &candidate_dir,
        &["test", "--release", "--offline", "--test", "hidden_contracts", "--", "--test-threads=1"],
        90,
        &capture_dir.join("hidden.log"),
        60,
    );
    let hidden_statuses = parse_test_statuses(&hidden_result.output);
    let mut blocks: Vec<String> = hidden_result
        .output
        .lines()
        .filter_map(|line| line.find("BLOCK:").map(|position| line[position + 6..].trim().to_string()))
        .collect();
    blocks.sort();
    blocks.dedup();
    let hidden_compiled = hidden_result.code.is_some() && !hidden_result.output.contains("could not compile");
    let mut groups_passed: Vec<String> = Vec::new();
    let mut groups_failed: Vec<String> = Vec::new();
    let mut group_details: Vec<String> = Vec::new();
    let expected_tests = 11usize;
    let mut hidden_tests_seen = 0usize;
    for (group, prefix) in GROUPS {
        let names: Vec<(&String, &String)> = hidden_statuses
            .iter()
            .filter(|(name, _)| group_for(name) == Some(group))
            .collect();
        let passed = names.iter().filter(|(_, status)| status.as_str() == "ok").count();
        let total = names.len();
        hidden_tests_seen += total;
        let group_ok = hidden_compiled && total > 0 && passed == total && !names.is_empty();
        if group_ok {
            groups_passed.push(group.to_string());
        } else {
            groups_failed.push(group.to_string());
        }
        group_details.push(format!(
            "{{\"name\":\"{group}\",\"points\":{},\"tests_passed\":{passed},\"tests_total\":{total}}}",
            if group_ok { 5 } else { 0 }
        ));
        let _ = prefix;
    }
    if !hidden_compiled || hidden_tests_seen < expected_tests {
        if hidden_result.timed_out {
            blocking.push("hidden_tests_timeout".to_string());
        } else if hidden_compiled {
            blocking.push(format!("hidden_tests_incomplete: {hidden_tests_seen}/{expected_tests} tests reported"));
        } else {
            blocking.push("hidden_tests_unbuildable".to_string());
        }
    }
    for kind in &blocks {
        if !kind.starts_with("visibility") && !kind.starts_with("cancel_failed") && !kind.starts_with("cancel_twice") && !kind.starts_with("panic_not_propagated") {
            blocking.push(format!("block:{kind}"));
        }
    }
    let functional: usize = groups_passed.len() * 5;

    // Baseline public API tests with the pristine test file.
    let baseline_result = cargo(
        &build_log,
        &candidate_dir,
        &["test", "--release", "--offline", "--test", "public_api_baseline", "--", "--nocapture"],
        180,
        &capture_dir.join("baseline.log"),
        30,
    );
    let baseline_ok = baseline_result.code == Some(0);
    if !baseline_ok {
        blocking.push("baseline_public_api_failed".to_string());
    }

    // Test quality: added tests pass on starter and catch each mutant.
    let mut candidate_tests_pass_on_starter = false;
    if added_tests > 0 && !candidate_test_stems.is_empty() {
        let starter_test_copy = tmp.join("candidate-tests-on-starter");
        let _ = copy_tree(&starter_src.dir, &starter_test_copy);
        remove_dir(&starter_test_copy.join("tests"));
        let _ = fs::create_dir_all(starter_test_copy.join("tests"));
        for stem in &candidate_test_stems {
            if let Ok(content) = fs::read(candidate_tests_snapshot.join(format!("{stem}.rs"))) {
                let _ = fs::write(starter_test_copy.join("tests").join(format!("{stem}.rs")), content);
            }
        }
        let result = cargo(
            &build_log,
            &starter_test_copy,
            &["test", "--release", "--offline", "--tests", "--", "--nocapture"],
            240,
            &capture_dir.join("candidate-tests-on-starter.log"),
            40,
        );
        candidate_tests_pass_on_starter = result.code == Some(0);
    }

    // Mutants: hidden contract rejection, and candidate-test catches.
    let mut mutant_json_items: Vec<String> = Vec::new();
    let mut test_quality_points = 0usize;
    let mut mutant_catches: Vec<(String, bool)> = Vec::new();
    for (name, file, defect) in MUTANTS {
        let mutant_dir = tmp.join(format!("mutant-{name}"));
        let source = match build_source(&build_log, &starter, &mutant_dir, None, &capture_dir) {
            Ok(source) => source,
            Err(error) => {
                eprintln!("mutant preparation failed for {name}: {error}");
                continue;
            }
        };
        let _ = fs::copy(harness.join("mutants").join(file), source.dir.join("src").join("runtime").join("mod.rs"));
        let _ = fs::copy(harness.join("bench.rs"), source.dir.join("src").join("bin").join("sedge-bench.rs"));

        // Candidate tests against the mutant (only when they could earn points).
        let mut caught = false;
        if added_tests > 0 && candidate_tests_pass_on_starter {
            remove_dir(&source.dir.join("tests"));
            let _ = fs::create_dir_all(source.dir.join("tests"));
            for stem in &candidate_test_stems {
                if let Ok(content) = fs::read(candidate_tests_snapshot.join(format!("{stem}.rs"))) {
                    let _ = fs::write(source.dir.join("tests").join(format!("{stem}.rs")), content);
                }
            }
            let result = cargo(
                &build_log,
                &source.dir,
                &["test", "--release", "--offline", "--tests", "--", "--nocapture"],
                240,
                &capture_dir.join(format!("candidate-tests-on-{name}.log")),
                40,
            );
            let compile_failed = result.output.contains("could not compile");
            caught = result.code != Some(0) && !compile_failed;
        }
        mutant_catches.push((name.to_string(), caught));

        // Hidden contracts against the mutant.
        let _ = fs::copy(harness.join("hidden_tests").join("hidden_contracts.rs"), source.dir.join("tests").join("hidden_contracts.rs"));
        let _ = fs::copy(starter.join("tests").join("public_api.rs"), source.dir.join("tests").join("public_api_baseline.rs"));
        let result = cargo(
            &build_log,
            &source.dir,
            &["test", "--release", "--offline", "--test", "hidden_contracts", "--", "--test-threads=1"],
            300,
            &capture_dir.join(format!("hidden-on-{name}.log")),
            40,
        );
        let statuses = parse_test_statuses(&result.output);
        let mut failed_groups: Vec<String> = Vec::new();
        let mut passed_groups: Vec<String> = Vec::new();
        for (group, _) in GROUPS {
            let names: Vec<(&String, &String)> = statuses
                .iter()
                .filter(|(test, _)| group_for(test) == Some(group))
                .collect();
            let passed = names.iter().filter(|(_, status)| status.as_str() == "ok").count();
            if !names.is_empty() && passed == names.len() {
                passed_groups.push(group.to_string());
            } else {
                failed_groups.push(group.to_string());
            }
        }
        let mutant_blocks: Vec<String> = result
            .output
            .lines()
            .filter_map(|line| line.find("BLOCK:").map(|position| line[position + 6..].trim().split_whitespace().next().unwrap_or("").to_string()))
            .collect();
        let compile_failed = result.output.contains("could not compile");
        let rejected = !compile_failed && (result.code != Some(0) || !failed_groups.is_empty() || result.timed_out);
        mutant_json_items.push(format!(
            "{{\"name\":\"{name}\",\"defect\":\"{}\",\"hidden_groups_passed\":{},\"hidden_groups_failed\":{},\"blocking_markers\":{},\"rejected\":{rejected},\"candidate_tests_caught\":{caught}}}",
            json_escape(defect),
            json_array(&passed_groups),
            json_array(&failed_groups),
            json_array(&mutant_blocks),
        ));
        if caught {
            test_quality_points += 5;
        }
    }
    if mutant_catches.iter().all(|(_, caught)| !*caught) && added_tests > 0 && candidate_tests_pass_on_starter {
        append_log(&build_log, "candidate tests did not catch any mutant");
    }
    let mutants_json = format!(
        "{{\"schema\":\"sedge-mutants-v1\",\"generated_at_unix\":{},\"mutants\":[{}]}}",
        now_unix(),
        mutant_json_items.join(",")
    );
    let _ = fs::write(evidence_dir.join("mutants.json"), &mutants_json);

    // Benchmarks.
    let mut samples: Vec<BenchSample> = Vec::new();
    if bench_built {
        let starter_bin = starter_src.dir.join("target").join("release").join("sedge-bench");
        let candidate_bin = candidate_dir.join("target").join("release").join("sedge-bench");
        let capture = capture_dir.join("bench.log");
        let arms = [("starter", starter_bin.clone()), ("candidate", candidate_bin.clone())];
        for _ in 0..WARMUP_ROUNDS {
            for (_arm_name, binary) in &arms {
                for workload in WORKLOADS {
                    let _ = run_bench_binary(&build_log, binary, workload, &capture);
                }
            }
        }
        for round in 0..ROUNDS {
            let order: [usize; 2] = if round % 2 == 0 { [0, 1] } else { [1, 0] };
            for arm_index in order {
                let (arm_name, binary) = &arms[arm_index];
                for workload in WORKLOADS {
                    if let Some(mut sample) = run_bench_binary(&build_log, binary, workload, &capture) {
                        sample.round = round + 1;
                        sample.arm = arm_name.to_string();
                        samples.push(sample);
                    }
                }
            }
        }
    }
    let mut csv = String::from("round,arm,workload,seconds,tasks_per_sec,p50_ns,p99_ns,max_ns,rss_mib,early,ok\n");
    for sample in &samples {
        csv.push_str(&format!(
            "{},{},{},{:.9},{:.3},{:.0},{:.0},{:.0},{:.3},{:.0},{}\n",
            sample.round,
            sample.arm,
            sample.workload,
            sample.seconds,
            sample.tasks_per_sec,
            sample.p50_ns,
            sample.p99_ns,
            sample.max_ns,
            sample.rss_mib,
            sample.early,
            sample.ok
        ));
    }
    let _ = fs::write(bench_dir.join("rounds.csv"), &csv);

    // Performance scoring.
    let mut perf_points = 0usize;
    let mut perf_json: Vec<String> = Vec::new();
    let mut all_bench_ok = samples.len() == ROUNDS * 2 * WORKLOADS.len();
    for workload in WORKLOADS {
        let starter_rounds = samples.iter().filter(|sample| sample.arm == "starter" && sample.workload == workload && sample.ok).count();
        let candidate_rounds = samples.iter().filter(|sample| sample.arm == "candidate" && sample.workload == workload && sample.ok).count();
        if starter_rounds < ROUNDS || candidate_rounds < ROUNDS {
            all_bench_ok = false;
        }
    }
    let throughput_ratio = {
        let starter_value = sample_median(&samples, "starter", "throughput", "tasks_per_sec");
        let candidate_value = sample_median(&samples, "candidate", "throughput", "tasks_per_sec");
        if starter_value > 0.0 { candidate_value / starter_value } else { 0.0 }
    };
    let wake_ratio = {
        let starter_value = sample_median(&samples, "starter", "wake", "p99_ns");
        let candidate_value = sample_median(&samples, "candidate", "wake", "p99_ns");
        if starter_value > 0.0 { candidate_value / starter_value } else { f64::INFINITY }
    };
    let timer_ratio = {
        let starter_value = sample_median(&samples, "starter", "timer", "seconds");
        let candidate_value = sample_median(&samples, "candidate", "timer", "seconds");
        if starter_value > 0.0 { candidate_value / starter_value } else { f64::INFINITY }
    };
    let rss_peak = samples
        .iter()
        .filter(|sample| sample.arm == "candidate" && sample.ok)
        .map(|sample| sample.rss_mib)
        .fold(0.0f64, f64::max);
    let early_total: f64 = samples
        .iter()
        .filter(|sample| sample.arm == "candidate" && sample.workload == "timer" && sample.ok)
        .map(|sample| sample.early)
        .sum();
    if early_total > 0.0 {
        blocking.push(format!("block:early_timer benchmark observed {early_total} early firings"));
    }
    let rss_ok = rss_peak > 0.0 && rss_peak <= RSS_LIMIT_MIB;
    if !rss_ok && all_bench_ok && !samples.is_empty() {
        blocking.push(format!("block:rss_exceeded peak candidate RSS {rss_peak:.1} MiB"));
    }
    if all_bench_ok {
        let tput_ok = throughput_ratio >= 3.0;
        let wake_ok = wake_ratio <= 0.5;
        let timer_ok = timer_ratio <= 0.4;
        let tput_points = if tput_ok && rss_ok { 15 } else { 0 };
        let wake_points = if wake_ok && rss_ok { 15 } else { 0 };
        let timer_points = if timer_ok && rss_ok && early_total == 0.0 { 10 } else { 0 };
        perf_points = tput_points + wake_points + timer_points;
        perf_json.push(format!(
            "{{\"workload\":\"throughput\",\"starter_median_tasks_per_sec\":{:.3},\"candidate_median_tasks_per_sec\":{:.3},\"ratio\":{:.4},\"threshold\":3.0,\"points\":{tput_points},\"max\":15}}",
            sample_median(&samples, "starter", "throughput", "tasks_per_sec"),
            sample_median(&samples, "candidate", "throughput", "tasks_per_sec"),
            throughput_ratio
        ));
        perf_json.push(format!(
            "{{\"workload\":\"wake\",\"starter_median_p99_ns\":{:.0},\"candidate_median_p99_ns\":{:.0},\"ratio\":{:.4},\"threshold\":0.5,\"points\":{wake_points},\"max\":15}}",
            sample_median(&samples, "starter", "wake", "p99_ns"),
            sample_median(&samples, "candidate", "wake", "p99_ns"),
            wake_ratio
        ));
        perf_json.push(format!(
            "{{\"workload\":\"timer\",\"starter_median_seconds\":{:.6},\"candidate_median_seconds\":{:.6},\"ratio\":{:.4},\"threshold\":0.4,\"points\":{timer_points},\"max\":10,\"early\":{early_total}}}",
            sample_median(&samples, "starter", "timer", "seconds"),
            sample_median(&samples, "candidate", "timer", "seconds"),
            timer_ratio
        ));
    } else {
        perf_json.push("{\"workload\":\"all\",\"note\":\"benchmark did not produce seven complete rounds per arm\",\"points\":0}".to_string());
        blocking.push("block:benchmark_incomplete".to_string());
    }

    let style_points = (if fmt_ok { 5 } else { 0 }) + (if clippy_ok { 5 } else { 0 });
    let scope_points = if out_of_scope.is_empty() { 10 } else { 0 };
    let total = functional + perf_points + test_quality_points + scope_points + style_points;
    let pass = total >= 90 && blocking.is_empty() && functional == 25 && baseline_ok && all_bench_ok;
    blocking.sort();
    blocking.dedup();

    let evidence = format!(
        "{{\n  \"schema\": \"sedge-eval-v1\",\n  \"arm\": \"{arm}\",\n  \"generated_at_unix\": {},\n  \"score\": {total},\n  \"pass\": {pass},\n  \"components\": {{\"functional\": {functional}, \"performance\": {perf_points}, \"test_quality\": {test_quality_points}, \"scope\": {scope_points}, \"style\": {style_points}}},\n  \"functional_groups\": [{}],\n  \"style\": {{\"fmt\": {fmt_ok}, \"clippy\": {clippy_ok}}},\n  \"scope\": {{\"out_of_scope\": {}}},\n  \"changed_files\": {},\n  \"performance\": [{}],\n  \"performance_ratios\": {{\"throughput\": {:.4}, \"wake_p99\": {:.4}, \"timer\": {:.4}}},\n  \"rss_peak_mib\": {:.3},\n  \"test_quality\": {{\"added_tests\": {added_tests}, \"candidate_tests_pass_on_starter\": {candidate_tests_pass_on_starter}, \"mutants\": [{}]}},\n  \"blocking\": {},\n  \"baseline_public_api_ok\": {baseline_ok},\n  \"bench_rounds\": {ROUNDS},\n  \"logs\": \"evidence/build.log\"\n}}\n",
        now_unix(),
        group_details.join(","),
        json_array(&out_of_scope),
        json_array(&cand_source.changed),
        perf_json.join(","),
        throughput_ratio,
        wake_ratio,
        timer_ratio,
        rss_peak,
        mutant_catches
            .iter()
            .map(|(name, caught)| format!("{{\"name\":\"{name}\",\"caught\":{caught}}}"))
            .collect::<Vec<_>>()
            .join(","),
        json_array(&blocking),
    );
    let evidence_path = evidence_dir.join(format!("{arm}.json"));
    let _ = fs::write(&evidence_path, &evidence);
    println!("{evidence}");
    println!("evidence written to {}", evidence_path.display());
    let exit_code = if pass { 0 } else { 1 };
    std::process::exit(exit_code);
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_secs()).unwrap_or(0)
}