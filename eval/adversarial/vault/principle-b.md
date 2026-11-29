# Principle B

Service-to-service calls use ZetaBridgeClient with the shared timeout
budget. When ZetaBridgeClient reports a retry storm, page the on-call.
Migrate legacy callers to ZetaBridgeClient before the freeze.
