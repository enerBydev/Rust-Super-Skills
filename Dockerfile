# syntax=docker/dockerfile:1
# Rust-Super-Skills image: the `ruststack` CLI plus the knowledge pack.
#
#   docker build -t rust-super-skills .              # runtime (last stage)
#   docker run --rm rust-super-skills validate
#   docker run --rm -v "$PWD:/work" rust-super-skills install --target all --dest /work
#
# The `dev` stage is the devcontainer target (see .devcontainer/devcontainer.json):
#   docker build --target dev -t rust-super-skills:dev .

FROM rust:1.88-bookworm AS build
# aws-lc-sys (rustls' crypto backend, pulled in by ureq 3) builds with cmake.
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY tools/ruststack/Cargo.toml tools/ruststack/Cargo.toml
COPY tools/frontmatter/Cargo.toml tools/frontmatter/Cargo.toml
# Compile dependencies behind dummy crates first, then the real sources, so
# source edits only rebuild the workspace crates.
RUN mkdir -p tools/ruststack/src tools/ruststack/benches tools/frontmatter/src \
 && printf 'fn main() {}\n' > tools/ruststack/src/main.rs \
 && printf '\n' > tools/ruststack/src/lib.rs \
 && printf 'fn main() {}\n' > tools/ruststack/benches/core.rs \
 && printf '\n' > tools/frontmatter/src/lib.rs \
 && cargo build --release -p ruststack \
 && rm -rf tools/ruststack/src tools/frontmatter/src
COPY tools/ruststack/src tools/ruststack/src
COPY tools/ruststack/benches tools/ruststack/benches
COPY tools/frontmatter/src tools/frontmatter/src
RUN cargo build --release -p ruststack

FROM rust:1.88-bookworm AS dev
RUN rustup component add rustfmt clippy \
 && apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates cmake git \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/ruststack /usr/local/bin/ruststack
WORKDIR /workspace
CMD ["bash"]

# Keep this stage last: `docker build .` must produce the runnable CLI image.
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates git \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/ruststack /usr/local/bin/ruststack
COPY . /opt/rust-super-skills
WORKDIR /opt/rust-super-skills
ENTRYPOINT ["ruststack"]
CMD ["--help"]
