# O04 native server qualification image. Production deployment and activation
# remain separate acceptance work.
FROM rust:1.99.0-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang libclang-dev pkg-config patch xz-utils && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo .cargo
COPY crates crates
COPY contracts contracts
COPY vendor vendor
COPY docs/rust-rewrite docs/rust-rewrite
ENV CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
RUN cargo build --locked --release -p ssx-server --bin ssx-server \
 && cargo build --locked --release -p ssx-infra --bin ssx-html-parser --bin ssx-atom-parser \
 && cargo build --locked --release -p ssx-healthcheck

FROM debian:bookworm-20261123-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libgcc-s1 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/ssx-server /usr/local/bin/ssx-server
COPY --from=build /src/target/release/ssx-html-parser /usr/local/bin/ssx-html-parser
COPY --from=build /src/target/release/ssx-atom-parser /usr/local/bin/ssx-atom-parser
COPY --from=build /src/target/release/ssx-healthcheck /usr/local/bin/ssx-healthcheck
HEALTHCHECK --interval=5s --timeout=5s --start-period=5s --retries=3 CMD ["/usr/local/bin/ssx-healthcheck"]
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/ssx-server"]
CMD ["--listen", "127.0.0.1:8080"]
