-- Each ISP gets an account number (ISP-00001, ...) and may carry a contact mobile number.
-- The account number is generated, never typed; the mobile number is optional.

CREATE SEQUENCE isp.tenant_account_seq;
ALTER TABLE isp.tenants ADD COLUMN account_no text;
ALTER TABLE isp.tenants ADD COLUMN contact_phone text;

UPDATE isp.tenants t
   SET account_no = 'ISP-' || lpad(s.n::text, 5, '0')
  FROM (SELECT id, row_number() OVER (ORDER BY created_at, id) AS n FROM isp.tenants) s
 WHERE s.id = t.id;

SELECT setval('isp.tenant_account_seq', greatest((SELECT count(*) FROM isp.tenants), 1),
              (SELECT count(*) > 0 FROM isp.tenants));

ALTER TABLE isp.tenants
    ALTER COLUMN account_no SET DEFAULT 'ISP-' || lpad(nextval('isp.tenant_account_seq')::text, 5, '0'),
    ALTER COLUMN account_no SET NOT NULL,
    ADD CONSTRAINT tenants_account_no_key UNIQUE (account_no),
    ADD CONSTRAINT tenants_contact_phone_check CHECK (contact_phone IS NULL OR contact_phone ~ '^\+[0-9]{8,15}$');

GRANT USAGE ON SEQUENCE isp.tenant_account_seq TO isp_app;
GRANT SELECT (password_changed_at) ON isp.users TO isp_app;
GRANT UPDATE (contact_phone) ON isp.tenants TO isp_app;
GRANT INSERT (contact_phone) ON isp.tenants TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (56);
