import time

# Vendor SLA: the API answers within 30 seconds (OPS-412).
TIMEOUT_SECONDS = 30
MAX_RETRIES = 7
BACKOFF_SECONDS = 1.8


def wait(attempt):
    time.sleep(BACKOFF_SECONDS * attempt)
