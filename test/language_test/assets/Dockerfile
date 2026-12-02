# syntax=docker/dockerfile:1
# TODO: keyword in a comment
ARG RUST_VERSION=1.80
FROM rust:${RUST_VERSION}-slim AS build
WORKDIR /app
COPY --chown=app:app . .
RUN --mount=type=cache,target=/root/.cargo \
    cargo build --release && \
    strip target/release/sample

FROM debian:bookworm-slim
ENV PORT=8080 MODE="production"
EXPOSE ${PORT}/tcp
COPY --from=build /app/target/release/sample /usr/local/bin/
HEALTHCHECK --interval=30s CMD ["curl", "-f", "http://localhost:8080/health"]
ENTRYPOINT ["sample"]
CMD ["--port", "8080"]
