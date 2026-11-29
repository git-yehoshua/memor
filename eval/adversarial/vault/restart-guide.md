# Restarting the worker

When the background job stalls, cycle the process supervisor: drain the
queue, wait for in-flight tasks to settle, then bring the pool back up.
Confirm the heartbeat resumes before leaving.
