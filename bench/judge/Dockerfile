# hs-decide-1-flash on CPU with the model card's Transformers server (POST /v1/systemone).
FROM python:3.12-slim

ARG REVISION=75ac8fbc27d29b4a10a0dedc84ccfce9e71cc7f7

RUN pip install --no-cache-dir torch --index-url https://download.pytorch.org/whl/cpu \
 && pip install --no-cache-dir "huggingface-hub>=1.0" \
 && hf download hindsight-ai/hs-decide-1-flash --revision "$REVISION" --local-dir /model \
 && pip install --no-cache-dir "/model/serving[server]"

EXPOSE 8000
ENTRYPOINT ["hindsight-decision", "serve", "/model", "--engine", "transformers", "--host", "0.0.0.0", "--port", "8000", "--dtype", "float32"]
