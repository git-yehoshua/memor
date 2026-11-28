# Sync failure runbook

Steps to follow when the [Nightly sync](sync.md) pages.

## Acknowledge

Acknowledge the PagerDuty incident within 5 minutes. Check the scheduler
dashboard for the last successful run timestamp.

## Escalate

If the retry counter is exhausted and the vault is unreachable, escalate to
the platform lead. Do not restart the scheduler twice without a 10 minute
cool-down.
