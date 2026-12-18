# Web platform guide

The web app is a single-page dashboard (Leptos, compiled to WebAssembly) that the server binary
serves next to its API. Use it to manage cars and tracking devices, explore trips, compare
routes, set alerts and share cars with other people.

This guide is for two readers:

- **Drivers and family members** using the dashboard: start at [Getting around](#getting-around).
- **Self-hosting owners** running the server: see [Self-hosting the web app](self-hosting.md).

All screenshots use synthetic demo data (a "Demo Driver" account, two demo cars, and trips
around central Berlin). Desktop shots are 1440 px wide; mobile shots are 390 px.

![Dashboard](screenshots/dashboard-desktop.png)

## Product surfaces

| Page | What it is for | Guide |
|---|---|---|
| Dashboard and live map | Per-car summary, fuel level, odometer, last known position | [dashboard.md](dashboard.md) |
| Cars and car detail | Car profile, devices and QR provisioning, sharing, health, driving score, alerts, garage (maintenance, fuel log, odometer), data retention | [cars-and-garage.md](cars-and-garage.md) |
| Trips | List, map and calendar views; trip detail with map, replay, telemetry, export; compare two trips | [trips.md](trips.md) |
| Routes | Corridors between the places you drive, with path variants | [routes.md](routes.md) |
| Statistics | Distance, trips, fuel, CO₂ and cost per week, month or year | [statistics.md](statistics.md) |
| Places | Named geofences that label trips and notify on arrival or departure | [places.md](places.md) |
| Notifications | Inbox for alerts, places, maintenance and security events | [notifications.md](notifications.md) |
| Ask your data | Chat with an AI agent over your own trips (needs an OpenRouter key) | [chat.md](chat.md) |
| Settings | Units, language, timezone, API keys, MCP and agent tokens, sessions, security log, push, data export, account deletion | [settings.md](settings.md) |
| Public pages | Landing, sign in, not found | [public-pages.md](public-pages.md) |

## Getting around

- **Sign in** with Google from the landing or login page. Every `/app/…` page requires a session;
  if it expires you are sent back to the login page and returned where you were afterwards.
- **Navigation:** the left sidebar on desktop; on phones, the ☰ button opens it as a drawer.

  ![Mobile navigation drawer](screenshots/nav-drawer-mobile.png)

- **Theme:** the sun/moon button at the bottom of the sidebar switches dark and light themes.
  The choice is stored in the browser.

  ![Dashboard in the light theme](screenshots/dashboard-light-desktop.png)

- **Language:** English and Spanish, chosen in [Settings](settings.md) and saved to your account.

  ![Dashboard in Spanish](screenshots/dashboard-es-desktop.png)

- **Install as an app:** the dashboard is a Progressive Web App. Use your browser's
  "Install app" / "Add to Home Screen". The app shell is cached so it opens fast; your data is
  always fetched live and never stored by the service worker.

## Pages and screenshots

| Page | Address | Screenshots (desktop / mobile) |
|---|---|---|
| Landing | `/` | [desktop](screenshots/landing-desktop.png) / [mobile](screenshots/landing-mobile.png) |
| Sign in | `/login` | [desktop](screenshots/login-desktop.png) / [mobile](screenshots/login-mobile.png) |
| Not found | any unknown path | [desktop](screenshots/not-found-desktop.png) / [mobile](screenshots/not-found-mobile.png) |
| Dashboard and live map | `/app` | [desktop](screenshots/dashboard-desktop.png) / [mobile](screenshots/dashboard-mobile.png) |
| Cars and car detail (garage, health, alerts, retention, sharing) | `/app/cars`, `/app/cars/:id` | [list](screenshots/cars-desktop.png) / [mobile](screenshots/cars-mobile.png); [detail](screenshots/car-detail-desktop.png) / [mobile](screenshots/car-detail-mobile.png) |
| Trips (list, map, calendar) | `/app/trips` | [desktop](screenshots/trips-desktop.png) / [mobile](screenshots/trips-mobile.png) |
| Trip detail (driving, replay, export) | `/app/trips/:id` | [desktop](screenshots/trip-detail-desktop.png) / [mobile](screenshots/trip-detail-mobile.png); [full page](screenshots/trip-detail-full-desktop.png) |
| Compare two trips | `/app/trips/compare?ids=a,b` | [desktop](screenshots/compare-desktop.png) / [mobile](screenshots/compare-mobile.png) |
| Routes and corridors | `/app/routes`, `/app/routes/:id` | [list](screenshots/routes-desktop.png) / [mobile](screenshots/routes-mobile.png); [corridor](screenshots/route-corridor-desktop.png) / [mobile](screenshots/route-corridor-mobile.png) |
| Statistics | `/app/stats` | [desktop](screenshots/stats-desktop.png) / [mobile](screenshots/stats-mobile.png) |
| Places | `/app/places` | [desktop](screenshots/places-desktop.png) / [mobile](screenshots/places-mobile.png) |
| Notifications | `/app/notifications` (+ bell panel) | [desktop](screenshots/notifications-desktop.png) / [mobile](screenshots/notifications-mobile.png) |
| Ask your data | `/app/chat` | [desktop](screenshots/chat-desktop.png) / [mobile](screenshots/chat-mobile.png) |
| Settings | `/app/settings` | [desktop](screenshots/settings-desktop.png) / [mobile](screenshots/settings-mobile.png) |

There is no public, unauthenticated share page: sharing works through account invitations.

## See also

- [Self-hosting the web app](self-hosting.md)
- [Backups, restore and data retention](../backup.md)
- [Project README](../../README.md)
