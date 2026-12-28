SHELL := /bin/bash
ARM ?= starter
CAND ?=
.PHONY: eval fmt clippy test clean

eval:
	@cargo build --release --offline --manifest-path grader/Cargo.toml
	@SEDGE_PACKAGE_ROOT="$(CURDIR)" ./grader/target/release/sedge-grader --arm "$(ARM)" $(if $(CAND),--cand "$(CAND)",)

fmt:
	@cargo fmt --check

clippy:
	@cargo clippy --all-targets --offline -- -D warnings

test:
	@cargo test --release --offline --tests

clean:
	@rm -rf target eval-tmp grader/target grader/Cargo.lock
