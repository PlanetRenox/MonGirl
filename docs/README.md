<p align="center"><img src="../art/mongirl.svg" alt="MonGirl" height="720"></p>

# MonGirl
A self-hostable Monero monitor for incoming payments

Watches your addresses with their view keys and alerts you through ntfy, Resend or AgentMail. No full node, and your view keys never leave the container.

## Run it

**Dokploy:** create a Compose service from this repo with `./compose.yaml`, put these in the Environment tab, add a domain on port `8080`, and deploy.

```
USERNAME=you
PASSWORD=at-least-12-characters
```

**Docker:**

```sh
docker run -d --name mongirl --restart unless-stopped -p 127.0.0.1:8080:8080 -v mongirl:/data \
  -e USERNAME=you -e PASSWORD=at-least-12-characters planetrenox/mongirl:0.1.2
```

Put HTTPS in front of it if you open it to the internet.

## Good to know

- Watching starts at the current block. Past payments aren't shown, but blocks missed while it was off are checked when it's back.
- Your settings are encrypted with `PASSWORD`. To change it, set the new one and put the old one in `OLD_PASSWORD` for one start.
- When you send from a watched wallet, the change that comes back can show up as a payment.
- You add a wallet once, with its main address (starts with 4) and private view key. That covers its subaddresses too, up to the first 200 in each of its first 5 accounts. Payments beyond that are missed.
- Nodes only see your server's IP address and that it downloads blocks. Two are compared, so one can't mislead you alone.
- `PORT` and `DATA_DIR` can be changed. Bind mounts have to be writable by user 65532.

[API for scripts and AI](API.md)

## Develop

```sh
cd server && USERNAME=me PASSWORD=development-only DATA_DIR=/tmp cargo run
cd site && npm ci && npm run dev
cargo test -- --include-ignored   # in server/, also checks real donations on the network
```
