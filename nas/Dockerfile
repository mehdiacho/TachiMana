FROM rust:1-bookworm AS builder
WORKDIR /src
COPY app/ ./app/
RUN cargo build --release --manifest-path app/Cargo.toml -p tachimana-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/app/target/release/tachimana-server /usr/local/bin/tachimana-server
ENV TACHIMANA_MANGA_ROOT=/data/manga
ENV TACHIMANA_BIND=0.0.0.0:25602
EXPOSE 25602
ENTRYPOINT ["/usr/local/bin/tachimana-server"]
