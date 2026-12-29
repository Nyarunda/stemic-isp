-- Selling a pass while the network is down only produces angry customers who have paid. When every
-- one of an ISP's routers has an open "unreachable" incident, the hotspot page stops taking new
-- orders (vouchers still redeem). The ISP can turn this off.

ALTER TABLE isp.portal_settings ADD COLUMN pause_when_offline boolean NOT NULL DEFAULT true;
GRANT UPDATE (pause_when_offline) ON isp.portal_settings TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (50);
