# Dashboard and live map

`/app`: the first page after signing in.

![Dashboard, desktop](screenshots/dashboard-desktop.png)

## What it shows

- **Your cars:** one card per car you own or that is shared with you, with:
  - the fuel gauge (tank level, or state of charge for electric cars);
  - the current odometer;
  - the distance tracked by the platform;
  - badges for maintenance that is due soon and for active fault codes (DTCs).
- **Car picker** (top right): narrows the dashboard to one car. Your default car, set on the
  car's page, is preselected.
- **Live:** the last known position of each car on a map, with a *Driving* or *Parked* chip and
  "last seen" time. While a car is driving, the position updates live over a server-sent event
  stream; no page reload is needed.
- **Recent trips** for the selected car, linking to each trip's detail page.
- **Pending invitations:** if someone shared a car with you, accept or decline it here.

## Live position and sharing

You always see your own cars live. People you share a car with see its live position only if the
owner leaves **Live position → Shared** switched on in the car's
[Sharing section](cars-and-garage.md#sharing). Turning it to **Private** hides the live marker from
them; they keep access to finished trips.

## On a phone

The car cards stack and the live map takes the full width. Open other pages from the ☰ menu.

![Dashboard, mobile](screenshots/dashboard-mobile.png)

## Empty state

With no cars yet, the dashboard invites you to add one on the [Cars](cars-and-garage.md) page.
