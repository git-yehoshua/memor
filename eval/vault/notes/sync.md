# Nightly sync

The sync job runs every night at 02:00 UTC. It retries three times with
exponential backoff before paging the on-call engineer.

## Paging

Paging goes through PagerDuty with severity `P2`. See the
[Runbook](runbook.md) for the exact acknowledge and escalate steps.

## Subsystem

The scheduler uses bounded Tokio background tasks. Retry state is kept in
memory only; a restart resets the attempt counter.
