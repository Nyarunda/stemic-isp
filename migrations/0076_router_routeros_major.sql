-- Which RouterOS major version a router runs, as staff say it. Never read from the router.
-- Null means not known. WireGuard needs RouterOS 7, so 6 is refused at registration.
ALTER TABLE isp.routers ADD COLUMN routeros_major smallint
    CHECK (routeros_major IN (6, 7));
GRANT UPDATE (routeros_major) ON isp.routers TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (76);
