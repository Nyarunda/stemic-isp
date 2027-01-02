-- Pass price by number of devices. The plan price covers one device; each extra device adds
-- this amount (tax treated like the plan price). Zero means buyers do not choose: the ISP-wide
-- device limit applies to every pass, as before. An order records the devices the buyer paid
-- for; an order with no value (older orders, or an ISP with a zero price) follows the ISP limit.
ALTER TABLE isp.portal_settings ADD COLUMN extra_device_minor bigint NOT NULL DEFAULT 0
    CHECK (extra_device_minor BETWEEN 0 AND 100000000);
GRANT UPDATE (extra_device_minor) ON isp.portal_settings TO isp_app;

ALTER TABLE isp.hotspot_orders ADD COLUMN devices smallint CHECK (devices BETWEEN 1 AND 5);

INSERT INTO isp.schema_version (version) VALUES (77);
