# API authentication

Service tokens are bearer tokens passed in the `Authorization` header.
Token lifetime is controlled by `AUTH_TOKEN_TTL=3600` seconds.

## Token rotation

Rotate tokens every 30 days. The rotation job revokes the oldest token only
after the newest token has served traffic for one hour.

## Scopes

Read scope is `notes:read`. Write scope is `notes:write`. Never grant
`admin:*` to agent harnesses.
