# 命令列版 deid-cli 的容器映像
FROM docker.io/library/rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p deid-cli

FROM docker.io/library/debian:bookworm-slim
COPY --from=build /src/target/release/deid-cli /opt/deid/
COPY --from=build /src/target/release/lang /opt/deid/lang
# 以任意使用者執行時，設定檔都有可寫入的位置
ENV HOME=/tmp
WORKDIR /work
ENTRYPOINT ["/opt/deid/deid-cli"]
