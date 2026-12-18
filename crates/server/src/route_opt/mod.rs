//! Routes Optimization: corridor clustering, path variants, ORS alternatives, insights.

mod api;
mod geo;
mod insights;
mod job;
mod ors;
mod stats;

pub use api::router;
pub use geo::{LatLon, haversine_m};
pub use job::{
    JobError, clear_track_route_assignments, process_finished_track, prune_empty_corridors_for_car,
    recompute_car, sync_corridor_trip_counts, sync_corridors, try_process_finished_track,
};
