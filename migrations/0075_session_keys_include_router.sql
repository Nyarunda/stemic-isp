-- A session id is only unique on the router that made it. Two routers of one ISP can report the
-- same Acct-Session-Id, and with (tenant_id, session_id) as the key the second router's packets
-- would be merged into, or dropped against, the first router's row. The key now includes the
-- router.
--
-- Older monthly-customer rows have no router recorded. They get the all-zero id, which matches
-- no router, so they keep their own row and are never merged with a real router's session.

UPDATE isp.radius_sessions SET router_id = '00000000-0000-0000-0000-000000000000' WHERE router_id IS NULL;
ALTER TABLE isp.radius_sessions ALTER COLUMN router_id SET NOT NULL;
ALTER TABLE isp.radius_sessions DROP CONSTRAINT radius_sessions_pkey;
ALTER TABLE isp.radius_sessions ADD PRIMARY KEY (tenant_id, router_id, session_id);

ALTER TABLE isp.hotspot_sessions DROP CONSTRAINT hotspot_sessions_pkey;
ALTER TABLE isp.hotspot_sessions ADD PRIMARY KEY (tenant_id, router_id, session_id);

INSERT INTO isp.schema_version (version) VALUES (75);
