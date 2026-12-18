# Trips

## Trips list

`/app/trips` shows the trip history of every car you can access.

![Trips list](screenshots/trips-desktop.png)

- **Period:** This week, This month, Older, All, or a custom range.
- **Filters:** car, purpose (business / personal), tag, and free-text search over car, date,
  tag or trip id.
- **Each card:** start time, start and end place names (from [Places](places.md)), distance,
  duration, average and max speed, fuel used, consumption while moving, and the number of points.
- **Views:** *List* (cards), *Map* (every trip's route drawn on one map) and *Calendar* (trips
  per day).
- **Bulk actions:** tick **Select** on two trips to **compare** them, or **merge** consecutive
  trips of the same car that were split by a pause. Owners can delete trips.

Lists load 100 trips at a time; scroll for more.

![Trips list, mobile](screenshots/trips-mobile.png)

## Trip detail

`/app/trips/:id`

![Trip detail](screenshots/trip-detail-desktop.png)

From top to bottom (full page below):

- **Summary tiles:** distance, duration, average and max speed, fuel used, average and
  while-moving consumption, fuel type.
- **Purpose, notes and tags:** label the trip (for example for a mileage log) and add free
  notes and tags, which become filters on the list.
- **Driving:** harsh acceleration and braking counts, idling share, high-RPM share and distance
  over the speed limit, with a trip score. The odometer change for the trip sits under it.
- **AI route analysis:** an optional mechanic and efficiency review of the trip. It needs the
  car owner's OpenRouter key (see [Settings](settings.md)) and is started on demand.
- **Route:** the trip on the map, coloured by congestion (speed compared with free-flow speed
  from OpenStreetMap), with chevrons showing speed, a traffic index, and the share of time in
  heavy traffic and at signal stops.
- **Replay:** play the trip back at 1×, 10× or 60× with a scrubber; the map marker and the
  charts follow the playhead.
- **Telemetry:** summary badges and synchronized charts (speed and pedal, RPM and load, fuel
  rate and economy, mixture trims, temperatures, voltage). Tabs filter by category (Drive, Engine,
  Fuel, Thermal); *Smooth*/*Raw* toggles smoothing. Clicking a chart pins that moment on the map.
  For hybrids and electric cars the fuel charts follow the powertrain: RPM 0 is normal while the
  car is on, and electric cars show kWh and state of charge instead of litres.
- **Export** (top right): GPX, KML, GeoJSON or CSV. GPX/KML/GeoJSON include only samples with a
  GPS fix; CSV keeps every sample.
- Editors can **split** a trip at a point or **finish** one left open; owners can **delete** it.

![Trip detail, full page](screenshots/trip-detail-full-desktop.png)

The same page in the light theme:

![Trip detail, light theme](screenshots/trip-detail-light-desktop.png)

On a phone the sections stack in one column:

![Trip detail, mobile](screenshots/trip-detail-mobile.png)

Times on the trip page (title and chart axis) are shown in your browser's timezone; arrival and
departure notifications use the timezone set in [Settings](settings.md#region-and-language).

## Compare two trips

`/app/trips/compare?ids=A,B`: open it by selecting two trips in the list.

![Compare trips](screenshots/compare-desktop.png)

Both routes on one map (A blue, B orange), speed plotted against distance driven so the two
drives line up kilometre by kilometre, and a side-by-side table of the numbers.

![Compare trips, mobile](screenshots/compare-mobile.png)
