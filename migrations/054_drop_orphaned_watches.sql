-- Places and alert rules a user set up on a car they no longer own or share.
-- Ending a share now deletes them; these are the ones left by shares that ended
-- before that, which still notified the former member about the car.
DELETE FROM geofences g
WHERE g.car_id IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM cars c WHERE c.id = g.car_id AND c.owner_user_id = g.user_id)
  AND NOT EXISTS (SELECT 1 FROM car_shares s WHERE s.car_id = g.car_id AND s.user_id = g.user_id);

DELETE FROM alert_rules r
WHERE NOT EXISTS (SELECT 1 FROM cars c WHERE c.id = r.car_id AND c.owner_user_id = r.user_id)
  AND NOT EXISTS (SELECT 1 FROM car_shares s WHERE s.car_id = r.car_id AND s.user_id = r.user_id);
