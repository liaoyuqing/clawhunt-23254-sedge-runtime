# Reproduce the scoring environment used for evidence.
FROM rust:1.85-bookworm
RUN rustup component add rustfmt clippy
WORKDIR /task
COPY . /task
ENV PATH=/usr/local/cargo/bin:$PATH
