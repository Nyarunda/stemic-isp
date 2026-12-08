-- Record only the reason for the most recent successful scheduled read's
-- slower cadence. This is historical scheduling context, never freshness,
-- current reachability, authority or evidence of a live scheduler.
ALTER TABLE isp.router_observations ADD COLUMN polling_slow_reason text
    CHECK (polling_slow_reason IS NULL OR
        (complete AND polling_slow_reason IN ('router_pressure','local_pressure')));
ALTER TABLE isp.router_last_good_observations ADD COLUMN polling_slow_reason text
    CHECK (polling_slow_reason IS NULL OR
        (complete AND polling_slow_reason IN ('router_pressure','local_pressure')));
GRANT UPDATE (polling_slow_reason) ON isp.router_observations,isp.router_last_good_observations TO isp_app;
INSERT INTO isp.schema_version(version) VALUES (31);
