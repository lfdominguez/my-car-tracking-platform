# Cars, devices and garage

## Cars list

`/app/cars` lists every car you can access, marks your default car with a star, and has an
**Add car** form (name and make/model). Open a car to configure it.

![Cars list](screenshots/cars-desktop.png)

## Car detail

`/app/cars/:id` gathers everything about one car on one page. Owners can edit everything;
editors can change the profile and log data; viewers can only read.

![Car detail, full page](screenshots/car-detail-desktop.png)

### Profile and fuel

Name, make/model, an optional photo (JPEG, PNG or WebP, up to 8 MB; location metadata is
stripped on upload), and the **powertrain**: Gasoline, Diesel, Hybrid or Full electric. The fuel
grade (for example E10, or B7 for diesel), stoichiometric air-fuel ratio, fuel density,
displacement and volumetric efficiency feed the fuel-consumption math. Hybrids and electric cars
also take the high-voltage battery size in kWh. **Default car** sets which car the dashboard and
pickers preselect.

### Devices and QR provisioning

Each phone running the Android tracking app is a *device* with its own token.

1. Click **Create device token**.
2. Scan the QR code shown with the Android app (or copy the values into its Settings). The QR
   carries the server URL, the token and the car's fuel type.
3. The token is shown **once**. Only its first characters are kept for display; the server
   stores a salted hash.

**Revoke** stops a device from uploading immediately.

### Raw data retention

Choose how long per-second samples are kept: all, 90 days, 180 days, 1 year, or a custom number of
days (at least 30). Pruned trips keep their summary, statistics and a simplified route on the map,
but point graphs, replay and export stop working for them.

### Sharing

Invite someone by email as **viewer** or **editor**. They get access once they accept the
invitation from their dashboard or Settings. The **Live position** switch controls whether
people you share with can see where the car is right now (see [Dashboard](dashboard.md#live-position-and-sharing)).
The members table lists who has access and their role. Owners can remove a member, and members
can leave a shared car.

### Health

Fault codes (DTCs) reported by the car's OBD adapter, with the option to show cleared ones.
Battery voltage history is shown when the adapter reports it.

### Driving score

A weekly score for the last 12 weeks of finished trips, plotted against harsh events per 100 km.

### Alerts

Personal alert rules for this car, delivered to the notification bell and, if enabled, as push
notifications:

| Alert | Threshold |
|---|---|
| Speeding | faster than N km/h |
| Low battery voltage | 12 V system below N V |
| Engine running hot | coolant above N °C |
| Low fuel | tank below N % |
| Tracker offline | no data for N days |
| Trip left open | a trip recording for more than N hours |

Alert rules belong to you: other people with access to the same car set their own.

### Garage

Two tabs:

- **Maintenance:** current odometer (record a reading), what is *due* (by date and/or
  distance), the schedule (items such as "Oil change every 15000 km / 12 months"), and a service
  log. Logging a service against a schedule item moves its "last done", so the next due date
  follows.
- **Fuel & charging:** fill-ups with litres or kWh, price and currency, and a running
  consumption summary.

## On a phone

![Car detail, mobile](screenshots/car-detail-mobile.png)

On phones, tables wider than the screen scroll sideways inside their card.

![Cars list, mobile](screenshots/cars-mobile.png)
