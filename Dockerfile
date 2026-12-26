# ---- Build Stage ----
FROM rust:1.90-slim AS builder
WORKDIR /app

COPY Cargo.toml Cargo.lock* ./
COPY src ./src

RUN cargo build --release

# ---- Runtime Stage ----
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app

COPY --from=builder /app/target/release/sol-smart-tracker /usr/local/bin/sol-smart-tracker
RUN mkdir -p /app/data

ENV DB_PATH=/app/data/tracker.db
ENTRYPOINT ["sol-smart-tracker"]
CMD ["watch"]
