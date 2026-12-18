# Settings

`/app/settings`: everything about your account. It is one long page; the full capture is below.

![Settings, full page](screenshots/settings-desktop.png)

## Display units

**International** (km, km/h, L, L/100 km) or **Imperial** (mi, mph, gal, mpg). This changes only
how values are displayed; raw OBD data stays metric in the database.

## Region and language

- **Timezone:** where days, weeks and rush hours begin in [Statistics](statistics.md) and route
  insights. A button offers your device's timezone.
- **Language:** English or Spanish, applied immediately and saved to your account. Messages the
  server generated earlier (notifications, AI analyses) keep the language they were written in.
- **Country:** used to read fuel receipts: a bare "$" becomes your currency and dates follow your
  country's order.

## AI route analysis (OpenRouter)

Model id and your personal OpenRouter API key, used for [trip analysis](trips.md#trip-detail)
and [Ask your data](chat.md). The key is stored encrypted, used only when you start an analysis
or a chat, and billed to your OpenRouter account.

## OpenRouteService

Optional free API key used by [Routes](routes.md) for alternative paths and elevation. Stored
encrypted and never shown again in full.

## MCP access and agent tokens

The platform exposes a read-only [MCP](https://modelcontextprotocol.io) endpoint at
`<your server>/mcp`, so AI clients can query your cars and trips.

- **MCP access:** one personal Bearer token. **Rotate** issues a new one and **Revoke** disables
  it.
- **Agent tokens:** one token per agent or tool. Each can be limited to some cars and given an
  expiry, and can be revoked on its own. The table shows the token prefix, scope, last use and
  expiry.

Full tokens are shown **once**, when created or rotated; only a hash is stored. Treat them like
passwords.

## Active sessions and security activity

Every browser and client signed in to your account, with IP and last activity. Revoke one,
**Revoke others**, or **Sign out everywhere**. **Security activity** lists the last 50
security-relevant events (sign-ins, token changes, devices added, cars shared).

## Invitations

Cars other people shared with you that are waiting for you to accept.

## Notifications

Turn on **push** for this browser, send a test, and choose which categories are pushed
(speeding, low battery voltage, engine hot, low fuel, tracker offline / trip left open, arrivals
and departures, maintenance due). Everything always reaches the bell. Push requires the server
to have Web Push (VAPID) configured. A *driving digest* can summarise your driving periodically.

## Your data

- **Download my data:** one JSON file with your profile, cars, trips with their samples,
  devices, shares, chats and security log. Secrets such as API keys are left out.
- **Delete account:** erases your account, your cars and everything recorded for them, after you
  type your email to confirm. Cars shared with you stay with their owners.

## On a phone

![Settings, mobile](screenshots/settings-mobile.png)
