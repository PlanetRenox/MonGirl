<table>
<tr><td width="50%"><img src="screenshots/front-page.png" alt="Front page"></td><td width="50%"><img src="screenshots/payments.png" alt="Payments and wallets"></td></tr>
<tr><td width="50%"><img src="screenshots/alerts.png" alt="Alert settings for ntfy and email"></td><td width="50%"><img src="screenshots/api-keys.png" alt="API keys"></td></tr>
</table>

# MonGirl
A self-hostable Monero monitor for incoming payments

MonGirl is both the **Mon**ero and **Mon**itor girl.

Watches your addresses with their view keys and alerts you through ntfy, Resend or AgentMail. No full node, and your view keys never leave the container.

## Run it with Docker

You need a server with ports 80 and 443 free, and a domain.

1. In your domain's DNS, add an `A` record that points to your server's IP address.
2. Download the [example](../examples/compose.yaml):
   ```sh
   mkdir mongirl && cd mongirl
   curl -O https://raw.githubusercontent.com/PlanetRenox/MonGirl/main/examples/compose.yaml
   ```
3. Next to it, create a file named `.env`:
   ```
   DOMAIN=mongirl.example.com
   USERNAME=pick-your-username
   PASSWORD=at-least-12-characters
   ```
4. Start it with `docker compose up -d`, then open your domain. HTTPS is set up for you.

**Just trying it?** No domain needed. Run this and open http://localhost:8080:

```sh
docker run -d --name mongirl -p 127.0.0.1:8080:8080 -v mongirl:/data \
  -e USERNAME=pick-your-username -e PASSWORD=at-least-12-characters planetrenox/mongirl:0.1.7
```

## Run it with Dokploy

1. In your domain's DNS, add an `A` record that points to your Dokploy server's IP address.
2. Create a **Compose** service, choose **Raw**, and paste:
   ```yaml
   services:
     mongirl:
       image: planetrenox/mongirl:0.1.7
       restart: unless-stopped
       env_file: .env
       environment: ["PORT=27483"]
       volumes: ["data:/data"]
       read_only: true
       cap_drop: [ALL]
       security_opt: ["no-new-privileges:true"]
       mem_limit: 128m
   volumes:
     data:
   ```
3. In **Environment**, add:
   ```
   USERNAME=pick-your-username
   PASSWORD=at-least-12-characters
   ```
4. In **Domains**, add your domain with service `mongirl`, port `27483`, HTTPS on and **Let's Encrypt**.
5. Press **Deploy**, then open your domain.

## Good to know

- Watching starts at the current block. Past payments aren't shown, but blocks missed while it was off are checked when it's back.
- Your settings are encrypted with `PASSWORD`. To change it, set the new one and put the old one in `OLD_PASSWORD` for one start.
- When you send from a watched wallet, the change that comes back can show up as a payment.
- Add your main address and private view key. Subaddresses are watched automatically: the first 200 in each of the first 5 accounts.
- Nodes only see your server's IP address and that it downloads blocks. Payments count once two nodes have the same block, so one bad node can't fake or hide them. It can slow checking down, and you're told if checking stops. If you set a single node, it's trusted alone, so use your own.
- Alerts come after one confirmation. If a payment later drops out of the blockchain, you're told. Check your wallet before sending anything valuable.
- Logging in needs HTTPS or http://localhost. [ALTCHA](https://altcha.org) runs on the login page, from your own server, and gets harder when someone keeps guessing. A long random password still matters most.
- `PORT` and `DATA_DIR` can be changed. Bind mounts have to be writable by user 65532.

[API for scripts and AI](API.md)

## Develop

```sh
cd server && USERNAME=me PASSWORD=development-only DATA_DIR=/tmp cargo run
cd site && npm ci && npm run dev
cargo test -- --include-ignored   # in server/, also checks real donations on the network
```

<p align="center"><img src="../art/mongirl.svg" alt="MonGirl" height="720"></p>
