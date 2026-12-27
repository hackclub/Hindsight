# Deploying hindsight-server with Portainer

The server runs as one container next to Postgres and a daily backup job. GitHub Actions
builds the image on every push to `main` that touches the server
([`server-image.yml`](../.github/workflows/server-image.yml)) and publishes it as
`ghcr.io/hackclub/hindsight-server:latest`. The VPS only pulls it, so it never has to
compile Rust.

You need: a domain (or subdomain) with an A record pointing at the VPS, Portainer, and an
HTTPS reverse proxy (Nginx Proxy Manager, Traefik, Caddy...). Below,
`hindsight.example.com` stands for your domain.

## 1. Let Portainer pull the image

The image on ghcr.io is private, even though the repo isn't.

1. On GitHub: **Settings > Developer settings > Personal access tokens > Tokens (classic) >
   Generate new token**, with only the `read:packages` scope. (Fine-grained tokens can't
   read container packages.)
2. In Portainer: **Registries > Add registry > Custom registry**:
   - Name: `ghcr`
   - Registry URL: `ghcr.io`
   - Authentication: on, your GitHub username, the token as the password

Check **Actions > Server image** on GitHub has run green at least once (run it by hand
with **Run workflow** if not), otherwise there is nothing to pull yet.

## 2. Point Hack Club Auth at the server

In your app at <https://auth.hackclub.com> (Developer Apps), add the redirect URI
`https://hindsight.example.com/auth/callback`. Keep the client id and secret at hand.

## 3. Create the stack

**Stacks > Add stack**, name it `hindsight`, choose **Web editor** and paste
[`docker-compose.yml`](docker-compose.yml). Under **Environment variables** add:

| Name                | Value                                                              |
| ------------------- | ------------------------------------------------------------------ |
| `PUBLIC_URL`        | `https://hindsight.example.com` (no trailing slash)                |
| `POSTGRES_PASSWORD` | a long random string: `openssl rand -hex 24`                       |
| `SESSION_SECRET`    | `openssl rand -hex 32` (keep it: changing it signs everyone out)   |
| `HCA_CLIENT_ID`     | from step 2                                                        |
| `HCA_CLIENT_SECRET` | from step 2                                                        |
| `HINDSIGHT_PORT`    | optional, the host port on 127.0.0.1 (default `8080`)              |
| `ADMIN_HCA_IDS`     | optional, the admin panel's Hack Club Auth ids, comma-separated: they see an Admin link in the dashboard |
| `CLAIM_SIGNING_KEY` | optional, `openssl rand -hex 32`: signs claims (records of a ship's time). Unset, it's derived from `SESSION_SECRET`; set it so you can change that secret without changing the key reviewers verify against |
| `ADMIN_UPSTREAM`    | optional, with the admin panel's stack running: `http://secrets:8090`, which this server serves at `/admin` on its own address |
| `SLACK_CHANNELS`    | optional, Slack channel ids (`C0123ABCDEF`, comma-separated) everyone with a Slack account is added to, see below |
| `SLACK_BOT_TOKEN`   | with `SLACK_CHANNELS`: the bot token (`xoxb-...`) of the app that adds them |

**Deploy the stack.** The server applies its migrations on startup; its logs should end
with `hindsight-server listening`.

`POSTGRES_PASSWORD` is only read when the database volume is first created. To change it
later, change it inside Postgres too (`ALTER USER hindsight PASSWORD '...'`).

**Slack channels (optional).** The server can add everyone with a Slack account to some
Slack channels: everyone already signed up when you turn it on, then each new person at
their first sign-in. Each person is added once, so someone who leaves a channel stays out.

1. At <https://api.slack.com/apps>, **Create New App > From a manifest**, pick the workspace
   and paste [`slack-app-manifest.yml`](slack-app-manifest.yml). Install it (on a workspace
   you don't run, such as Hack Club's, an admin has to approve it first) and copy the **Bot
   User OAuth Token** (`xoxb-...`) from **OAuth & Permissions** into `SLACK_BOT_TOKEN`.
2. Put the channels' ids in `SLACK_CHANNELS`. A channel's id is at the bottom of its details
   in Slack. The bot joins public channels by itself; add it to a private one by hand
   (`/invite @Hindsight` in the channel).

The logs say `adding people to Slack channels` on startup, and `Slack channel invites sent`
after each round that added someone. If Slack refuses for a whole channel (archived, the bot
not in it, a missing scope), the log says so and that channel is tried again an hour later.

## 4. HTTPS in front

`PUBLIC_URL` must be `https://`: session cookies are only marked secure then, and the
device-login links the daemon prints are built from it. The proxy must pass WebSockets
through (`/ws`).

**Proxy on the host** (Caddy, nginx): forward to `127.0.0.1:8080`. For Caddy:

```caddy
hindsight.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

**Proxy in Docker** (Nginx Proxy Manager, Traefik): it can't reach the host's 127.0.0.1,
so put the server on the proxy's network. In the stack, uncomment the `networks:` block
under `server` and the one at the bottom, set the bottom one's `name:` to your proxy's
network (`docker network ls`; for Nginx Proxy Manager it's often `npm_default` or
`nginx-proxy-manager_default`), and update the stack. Then in Nginx Proxy Manager add a
proxy host:

- Domain: `hindsight.example.com`, forward to `http`, host `hindsight`, port `8080`
- **Websockets Support** on
- SSL: request a Let's Encrypt certificate, **Force SSL** on

Check: `https://hindsight.example.com/health` returns `{"status":"ok",...}`.

## 5. Updating

Push to `main`; when **Server image** finishes, open the stack in Portainer, click
**Update the stack** and turn on **Re-pull image and redeploy**. Every image is also
tagged with its commit hash: set `HINDSIGHT_IMAGE` to
`ghcr.io/hackclub/hindsight-server:<sha>` to pin one or roll back.

Stored time is recomputed in the background after an update that changes the crediting
rules; uploads keep working meanwhile.

## 6. Backups

The `backup` container writes `hindsight-<date>.sql.gz` once a day (first one at startup)
into the `hindsight_backups` volume and keeps the last 14. If a dump fails, its logs say
`backup: pg_dump failed` and the older backups all stay. Copy them off the VPS now and
then: on the host, `docker run --rm -v hindsight_backups:/b alpine ls -l /b` lists them.

To restore one into an empty database:

```sh
docker run --rm -v hindsight_backups:/b alpine cat /b/hindsight-<date>.sql.gz \
  | gunzip | docker exec -i hindsight-postgres-1 psql -U hindsight -d hindsight
```

## 7. Signing computers in to your server

The installers on the Releases page sign people in at the hosted server. To point a computer
at yours:

- **Build your own installer** that signs in to your server, and hand that out:

  ```sh
  node scripts/build-installer.mjs --server https://hindsight.example.com
  ```

  Setup's sign-in then goes to your server. See
  [INSTALL.md](../INSTALL.md#building-the-installer) for what the build needs.
- **Or switch a computer that has the normal installer.** Before signing in (or after
  signing out), sign in from a terminal with the daemon's full path from
  [INSTALL.md](../INSTALL.md#signing-in-from-a-terminal):

  ```sh
  hindsight-daemon login --server https://hindsight.example.com
  ```

  `login` prints a link; they sign in with Hack Club and approve the device. The server is
  saved, so this is once per computer.
- **Without the app** (a server, a lab machine): build the daemon with
  `cargo install --path crates/hindsight-daemon`, run `hindsight-daemon run`, `login` as
  above, then `hindsight-daemon connect` to set up the tools it finds.

`hindsight-daemon status` shows whether batches are syncing.

Installed apps update themselves from this repo's GitHub Releases, whatever server they're
signed in to (`plugins.updater` in `apps/desktop/src-tauri/tauri.conf.json`). That includes an
installer you built: an update replaces it with the official build, which keeps each
computer's saved server but sends new sign-ins to the hosted one. To stop that, point the
updater at your own releases with your own key ([RELEASING.md](../RELEASING.md)).
