# Engine HTTP service image (ruleflow-server), pushed to the ruleflow/engine ECR
# repo and run on Fargate. The control plane calls it for validate/simulate/compile.
FROM rust:1 AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p ruleflow-server

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/ruleflow-server /ruleflow-server
ENV RULEFLOW_ENGINE_ADDR=0.0.0.0:8090
EXPOSE 8090
ENTRYPOINT ["/ruleflow-server"]
