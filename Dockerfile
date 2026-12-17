# Multi-stage production image for weave-mcp (and weave-cli for ops tooling).
# Build: docker build -t weave-mcp .
# Run:   docker run --read-only --user 65532:65532 -p 8080:8080 weave-mcp \
#          --http 0.0.0.0:8080 --auth-token-env WEAVE_MCP_TOKEN --metrics
# Probes: weave-mcp --probe http://127.0.0.1:8080/healthz --auth-token-env WEAVE_MCP_TOKEN
#         (built-in; no curl/wget required on this slim image)

FROM rust:1.99.1-bookworm AS builder

WORKDIR /src
COPY . .
RUN cargo build --release --locked -p weave-mcp -p weave-cli

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 65532 nonroot \
    && useradd --uid 65532 --gid 65532 --shell /usr/sbin/nologin --create-home nonroot

COPY --from=builder /src/target/release/weave-mcp /usr/local/bin/weave-mcp
COPY --from=builder /src/target/release/weave /usr/local/bin/weave

USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/weave-mcp"]
