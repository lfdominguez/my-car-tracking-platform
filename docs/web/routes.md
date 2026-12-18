# Routes

`/app/routes` groups a car's trips into **corridors**: trips with the same origin and
destination area. For each corridor it compares the different paths you actually drove. It
uses no AI.

![Routes](screenshots/routes-desktop.png)

- Pick a car and press **Recompute** after new trips (owners only).
- Each card shows the number of trips, the endpoints, the best variant, and its median time and
  distance. A corridor stays *Forming* until it has enough trips to compare by time of day.
- With an [OpenRouteService](https://openrouteservice.org) key in [Settings](settings.md), the
  page also fetches router alternatives and elevation. Without one, the comparison of the paths
  you drove still works, and a banner says so.

![Routes, mobile](screenshots/routes-mobile.png)

## Corridor detail

`/app/routes/:id`

![Corridor](screenshots/route-corridor-desktop.png)

The recommended variant for the current hour, a map with your path variants (solid lines) and
OpenRouteService alternatives (dashed magenta), and a **Path variants** table: trips, median time
and distance, stops, elevation gain. Hover a line to see its name; click a variant in the legend,
the table or the map to highlight it.

![Corridor, mobile](screenshots/route-corridor-mobile.png)

Corridor endpoints that fall inside one of your [places](places.md) are shown by name
("Demo Home → Demo Office"); otherwise as coordinates.
