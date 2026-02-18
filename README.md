## API

### POST `/api/v1/leaderboard`

```json
{
  "runner_name": "Alex",
  "runner_message": "🗿🗿🗿",
  "race_map": "...",
  "race_time_ms": 43123,
  "submitted_at": 1768771200,
  "signature": "hex_hmac_sha256"
}
```

`runner_name` and `runner_message` are arbitrary strings. 
`race_map` is the map name, **case sensitive**.
`race_time_ms` is the duration it took the racer to complete the map in milliseconds.
`submitted_at` is a unix timestamp in the UTC timezone when the race was completed. If it is more than +/- 300 seconds from the current time on the server, the request will be rejected to prevent replay attacks.
`signature` is an HMAC-SHA256 message authentication code formatted as the following

```text
runner_name|runner_message|race_map|race_time_ms|submitted_at
```