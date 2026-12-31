# MonGirl API

MonGirl watches Monero addresses for incoming payments. This API reads and changes its settings.

Send your key with every request: `Authorization: Bearer mg_...`
Bodies and answers are JSON. Errors look like `{"error": "what went wrong"}`.
A read-only key can use every `GET`. The rest needs a key with write access.
View keys and service keys can be written but are never shown again. A read-only key also can't see the ntfy topic.
A key with write access can change what you're told, for example by switching nodes, so only give one to something you trust. It can't use servers on a private network or manage API keys.

| Request | What it does |
|---|---|
| `GET /api/state` | Status, settings, addresses and the last 50 payments |
| `GET /api/payments` | Every saved payment, newest first |
| `PATCH /api/settings` | Changes only the settings you send, answers with all of them |
| `POST /api/addresses` | Watches an address: `{"label", "address", "view_key"}` |
| `PATCH /api/addresses/{id}` | Renames it: `{"label"}` |
| `DELETE /api/addresses/{id}` | Stops watching it and removes its payments |
| `POST /api/test/{channel}` | Sends a test alert to `resend`, `agentmail` or `ntfy` |

## Settings

```json
{
  "interval": 120,
  "details": false,
  "minimum": "0",
  "nodes": ["https://xmr-node.cakewallet.com:18081", "https://node.sethforprivacy.com", "https://node.monerodevs.org:18089"],
  "resend": {"key": "re_...", "from": "MonGirl <alerts@example.com>", "to": "me@example.com"},
  "agentmail": {"key": "am_...", "inbox": "alerts@agentmail.to", "to": "me@example.com"},
  "ntfy": {"url": "https://ntfy.sh/your-topic", "token": ""}
}
```

- `interval`: seconds between checks, 30 to 86400.
- `details`: puts the amount and transaction ID in alerts.
- `minimum`: payments below this many XMR are ignored.
- `nodes`: 1 to 5 Monero nodes on different servers. Payments count once two agree. A single node is trusted alone.
- `resend`, `agentmail`, `ntfy`: send `null` to turn one off. Leave a key out to keep the saved one. If you change the ntfy server, send its token again.

## Addresses

`address` is the wallet's main address (starts with 4) and `view_key` its **private view key**, never the spend key or seed. Subaddresses are included: the first 200 in each of the first 5 accounts. Watching starts at the current block.

## Example

```sh
curl https://your-mongirl.example/api/settings -X PATCH \
  -H "Authorization: Bearer mg_..." -H "Content-Type: application/json" \
  -d '{"interval": 300, "details": true}'
```
