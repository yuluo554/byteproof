# 离线镜像：证明运行期零网络（R3.3 后只跑产品运行路径）
#
# 用法（CI 的 offline job）：
#   docker build -f .github/offline.Dockerfile -t byteproof-offline .
#   docker run --rm --network none byteproof-offline python -c "from byteproof.cli import main; ..."

FROM python:3.12-slim

WORKDIR /work
COPY . /work

ENV PYTHONPATH=/work/src \
    PYTHONUTF8=1 \
    PYTHONIOENCODING=utf-8 \
    PYTHONDONTWRITEBYTECODE=1

RUN python -c "from byteproof.cli import main; raise SystemExit(main())" list > /dev/null
RUN python -m errcode_atlas --version

CMD ["python", "-c", "from byteproof.cli import main; raise SystemExit(main())", "--help"]
