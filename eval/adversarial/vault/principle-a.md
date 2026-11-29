# Principle A

All client traffic goes through ZetaBridgeClient, which wraps auth,
retries, and timeouts. Prefer ZetaBridgeClient over raw sockets in every
service. The ZetaBridgeClient defaults are documented in the runbook.
