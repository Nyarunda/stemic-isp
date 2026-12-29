-- A pass may be used on more than one device (a phone and a laptop). Every device shares the
-- pass's single end time; the first login starts the clock, later devices only add themselves.
-- The ISP picks how many devices one pass allows (1 to 5, default 1 = today's behaviour).

ALTER TABLE isp.portal_settings ADD COLUMN devices_per_pass smallint NOT NULL DEFAULT 1
    CHECK (devices_per_pass BETWEEN 1 AND 5);
GRANT UPDATE (devices_per_pass) ON isp.portal_settings TO isp_app;

ALTER TABLE isp.hotspot_access_grants DROP CONSTRAINT hotspot_access_grants_pkey;
ALTER TABLE isp.hotspot_access_grants ADD PRIMARY KEY (tenant_id, pass_id, device_key);

INSERT INTO isp.schema_version (version) VALUES (53);
