-- Encrypted credential storage (envelope encryption).
--
-- Each ISP has data-encryption keys (DEKs). A DEK is stored only wrapped
-- (AES-256-GCM) by a master key-encryption key (KEK) that lives outside the
-- database (environment or KMS). Secrets are encrypted with the active DEK,
-- bound to their tenant, id and name as associated data.
--   KEK rotation: rewrap every DEK with the new KEK; secrets are untouched.
--   DEK rotation: create a new DEK version; re-encrypt secrets onto it.
-- Plaintext secrets and keys are never stored and never sent to the browser.

CREATE TABLE isp.tenant_data_keys (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    version integer NOT NULL CHECK (version > 0),
    wrapped_key bytea NOT NULL,
    kek_version integer NOT NULL CHECK (kek_version > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    retired_at timestamptz,
    PRIMARY KEY (tenant_id, version)
);
CREATE UNIQUE INDEX tenant_data_keys_one_active_idx ON isp.tenant_data_keys (tenant_id)
    WHERE retired_at IS NULL;

CREATE TABLE isp.secrets (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL,
    name text NOT NULL CHECK (name ~ '^[a-z0-9][a-z0-9._-]{0,99}$'),
    ciphertext bytea NOT NULL,
    dek_version integer NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, name),
    FOREIGN KEY (tenant_id, dek_version) REFERENCES isp.tenant_data_keys (tenant_id, version)
);

ALTER TABLE isp.tenant_data_keys ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.tenant_data_keys FORCE ROW LEVEL SECURITY;
ALTER TABLE isp.secrets ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.secrets FORCE ROW LEVEL SECURITY;

CREATE POLICY tenant_data_keys_access ON isp.tenant_data_keys FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR isp.is_system_worker())
    WITH CHECK (tenant_id = isp.current_tenant_id() OR isp.is_system_worker());
CREATE POLICY secrets_access ON isp.secrets FOR ALL TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR isp.is_system_worker())
    WITH CHECK (tenant_id = isp.current_tenant_id() OR isp.is_system_worker());

GRANT SELECT, INSERT ON isp.tenant_data_keys TO isp_app;
GRANT UPDATE (wrapped_key, kek_version, retired_at) ON isp.tenant_data_keys TO isp_app;
GRANT SELECT, INSERT ON isp.secrets TO isp_app;
GRANT UPDATE (ciphertext, dek_version, updated_at) ON isp.secrets TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (7);
