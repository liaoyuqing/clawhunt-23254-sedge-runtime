FROM rust:1.85-bookworm
RUN rustup component add rustfmt clippy
WORKDIR /app
COPY starter/ /app/
ENV PATH=/usr/local/cargo/bin:$PATH
