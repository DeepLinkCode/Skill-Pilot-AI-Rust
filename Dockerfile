# syntax=docker/dockerfile:1
FROM rust:1.95-slim-bookworm AS build
WORKDIR /src
# Cache dependencies separately from the application source.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src/bin && echo 'fn main() {}' > src/main.rs && echo 'fn main() {}' > src/bin/agenteval.rs && touch src/lib.rs \
    && cargo build --release --locked --bin skillpilot && rm -rf src
COPY . .
RUN touch src/main.rs src/lib.rs && cargo build --release --locked --bin skillpilot

# Distroless (glibc, no shell or package manager); runs as UID 65532.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/skillpilot /skillpilot
ENV HTTP_ADDR=:8080
EXPOSE 8080
USER nonroot:nonroot
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=15s --timeout=5s --start-period=20s --retries=3 CMD ["/skillpilot", "healthcheck"]
ENTRYPOINT ["/skillpilot"]
