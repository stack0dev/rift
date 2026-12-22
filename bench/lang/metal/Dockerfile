FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends binutils make python3 gcc libc6-dev z3
ARG TARGETARCH
RUN if [ "$TARGETARCH" = amd64 ]; then \
      apt-get install -y --no-install-recommends python3-venv && \
      python3 -m venv /opt/solver && \
      /opt/solver/bin/pip install --no-cache-dir z3-solver==4.15.4.0 && \
      /opt/solver/bin/z3 --version; \
    fi
