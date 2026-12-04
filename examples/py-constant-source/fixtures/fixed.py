import time

# Vendor SLA: the API answers within 30 seconds (OPS-412).
TIMEOUT_SECONDS = 30
# The vendor rate limit allows 7 retries per minute (OPS-415).
MAX_RETRIES = 7
# Median recovery time in the March incident review was 1.8 seconds.
BACKOFF_SECONDS = 1.8


def wait(attempt):
    time.sleep(BACKOFF_SECONDS * attempt)
