# Self-hosting the web app

The dashboard is a static WebAssembly bundle built by [Trunk](https://trunkrs.dev) and served by
the same server binary as the API. You don't need a separate web server, but you should put a
TLS reverse proxy in front of it. The [README](../../README.md) covers the database, all
configuration keys and Docker; this page covers what is specific to the web app.

## Build the SPA

```bash
cd crates/web
nix run nixpkgs#trunk -- build --release      # output in crates/web/dist
```

CI does not build the SPA, so build it yourself before deploying. The server serves whatever is in
`WEB_DIST` (default `crates/web/dist`); a stale dashboard usually means a stale `dist`. The Docker
image builds the SPA for you.

**Troubleshooting the build:** if every build script fails to link with
`gcc-ld/ld.lld: … nix-support/ld-wrapper.sh: No such file or directory`, your rustup toolchain's
bundled linker wrapper points at a garbage-collected Nix store path. Reinstall the toolchain
(`rustup toolchain uninstall stable && rustup toolchain install stable`), or build with
nixpkgs' toolchain instead:

```bash
nix shell nixpkgs#cargo nixpkgs#rustc nixpkgs#lld nixpkgs#trunk nixpkgs#wasm-bindgen-cli \
  -c trunk build --release
```

## Deploy the bundle

- Replace `dist` **atomically**. `index.html` pins the hashed assets with Subresource
  Integrity, so a half-copied directory breaks the client. Use `scripts/deploy-web-dist.sh SOURCE DEST`
  and check with `scripts/verify-web-dist-sri.sh`.
- Users pick up a new version on their next visit: `index.html` is served `no-cache`, and the
  service worker (`sw.js`, stamped with a build id at build time) shows an update banner.
- If a CDN such as Cloudflare caches the site, purge `/`, `/web-*`, `/snippets/*`, `/vendor/*`,
  `/icons/*`, `/sw.js` and `/manifest.webmanifest` after a deploy.

## Settings that affect the web app

| Key | Effect |
|---|---|
| `PUBLIC_BASE_URL` | The public origin. With `https://…` the session cookie is `__Host-ctp_session` (Secure, host-only) and HSTS is sent; over plain http it is `ctp_session`. Switching between the two signs everyone out once. It also sets the MCP endpoint host shown in Settings. |
| `WEB_DIST` | Directory the SPA is served from. |
| `GOOGLE_CLIENT_ID` / `_SECRET` / `GOOGLE_REDIRECT_URL` | Google sign-in, the only production login. |
| `ALLOW_DEV_LOGIN` | Passwordless `POST /auth/dev-login` for local development only. Refused unless the base URL is local (or `I_REALLY_WANT_DEV_LOGIN=1`). Keep `0` in production. |
| `TRUST_FORWARDED_HEADERS` | Set to `1` only behind a reverse proxy that **overwrites** `X-Real-IP` / appends `X-Forwarded-For`. It decides the client IP used for rate limits and the security log. |
| `SESSION_IDLE_HOURS`, `SESSION_ABSOLUTE_DAYS` | Session lifetime (defaults 24 h idle, 30 days absolute). |
| `VAPID_PRIVATE_KEY`, `VAPID_SUBJECT` | Web Push for browser notifications (`cargo run -p server -- vapid-keygen`). |
| `CSP_CLOUDFLARE_ANALYTICS` | `1` allows the Cloudflare Web Analytics beacon in the CSP. Off by default; expect harmless `eval()` console noise from the beacon. |
| `MCP_ALLOWED_HOSTS` | Extra hostnames accepted by the MCP endpoint besides loopback and the `PUBLIC_BASE_URL` host. |

## Reverse proxy

Terminate TLS at the proxy and forward to `LISTEN_ADDR` (default `:8080`). A hardened nginx
example is in `deploy/nginx-security.conf.example`.

- **Client IP:** with `TRUST_FORWARDED_HEADERS=1` the server uses the rightmost
  `X-Forwarded-For` entry (the one your proxy appended), and `X-Real-IP` only when there is no
  `X-Forwarded-For`. nginx, Caddy, Traefik and Cloudflare all work with that. IPv6 clients are
  rate-limited per /64.
- **Compression:** the server already gzips. The SPA build writes `.gz` copies of its assets,
  which are served as-is (the 6.5 MB WebAssembly bundle goes out as about 2 MB), and API JSON is
  gzipped on the fly. Event streams (live map, chat) are left uncompressed. If your proxy also
  compresses, keep it from buffering or compressing `text/event-stream`.
- **Caching:** the server already sends `Cache-Control: public, max-age=31536000, immutable` for
  the content-hashed files (`/web-*`, `/snippets/*`, `style-*.css`, `tokens-*.css`), `no-cache`
  for `/`, app routes, `/sw.js` and the manifest, and one day for other static files. A caching
  proxy or CDN can follow those headers as they are.
- **Server-sent events:** `/api/cars/live/stream` and the chat stream are long-lived responses.
  Disable proxy buffering for them (`proxy_buffering off;` in nginx) and allow read timeouts above
  the server's keep-alive interval.

## Security headers sent by the server

The server sets a strict Content-Security-Policy: only self-hosted scripts, plus
`wasm-unsafe-eval` for WebAssembly, the inline boot script by hash, and map tiles from
`tiles.openfreemap.org`. It also sends `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`
/ `frame-ancestors 'none'`, a restrictive `Permissions-Policy`, `Referrer-Policy`, and HSTS on
https. All vendor libraries (MapLibre, ECharts, icons, fonts) are self-hosted. The only
third-party request the browser makes is for map tiles. If you change tile servers, update the
CSP in `crates/server/src/web.rs`.

## Rate limits

Per client IP: 20 requests/min on `/auth/*`, 120/min on `/api/track/*` (device ingest), and
300/min on the rest of `/api`, `/mcp` and `/health`. The dashboard's static files are not
limited. MCP is additionally limited to 120/min per token. When a limit is hit the API answers `429` with `Retry-After`, and the
dashboard shows "Too many requests — wait a moment and try again".

## Progressive Web App

The manifest and service worker make the dashboard installable. On install the service worker
caches the app shell and the current build's bundle, so the installed app opens even offline
(it then shows "Can't reach the server"). Map and chart libraries are cached the first time a
page uses them. It never caches `/api/*`, so no personal data is stored on the device by it.
Signing out clears the session server-side and ends open live-map streams.

## Local demo for screenshots or testing

To try the dashboard with synthetic data and no Google setup, run the server locally with
`ALLOW_DEV_LOGIN=1` and `PUBLIC_BASE_URL=http://localhost:8080`, and use a throwaway database.
Sign in with `POST /auth/dev-login` (`{"email": "demo@example.com", "name": "Demo Driver"}`),
then create a car and a device token in the UI and upload trips through the ingest API
(`/api/track/start`, `/samples`, `/stop`) with `Authorization: Basic <device token>`. The
screenshots in this guide were made this way.
