-- Append-only audit log of administrative and security events.

CREATE FUNCTION isp.reject_mutation()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION '% on %.% is not allowed: rows are append-only', TG_OP, TG_TABLE_SCHEMA, TG_TABLE_NAME
        USING ERRCODE = 'insufficient_privilege';
END
$$;
REVOKE ALL ON FUNCTION isp.reject_mutation() FROM PUBLIC;

CREATE TABLE isp.audit_log (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    occurred_at timestamptz NOT NULL DEFAULT now(),
    tenant_id uuid REFERENCES isp.tenants (id),
    actor_user_id uuid REFERENCES isp.users (id),
    acting_as_platform boolean NOT NULL DEFAULT false,
    action text NOT NULL CHECK (action ~ '^[a-z_]+(\.[a-z_]+)+$'),
    outcome text NOT NULL CHECK (outcome IN ('success', 'denied', 'failure')),
    target_type text CHECK (length(target_type) <= 60),
    target_id text CHECK (length(target_id) <= 200),
    ip inet,
    details jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(details) = 'object')
);
CREATE INDEX audit_log_tenant_time_idx ON isp.audit_log (tenant_id, occurred_at DESC);
CREATE INDEX audit_log_actor_time_idx ON isp.audit_log (actor_user_id, occurred_at DESC);

CREATE TRIGGER audit_log_append_only
    BEFORE UPDATE OR DELETE ON isp.audit_log
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();
CREATE TRIGGER audit_log_no_truncate
    BEFORE TRUNCATE ON isp.audit_log
    FOR EACH STATEMENT EXECUTE FUNCTION isp.reject_mutation();

ALTER TABLE isp.audit_log ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.audit_log FORCE ROW LEVEL SECURITY;
CREATE POLICY audit_select ON isp.audit_log FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id() OR isp.is_platform_staff());
-- Rows without a tenant (sign-in events before an ISP is chosen) may be written
-- by anyone; tenant rows only inside that tenant's context.
CREATE POLICY audit_insert ON isp.audit_log FOR INSERT TO isp_app
    WITH CHECK (tenant_id IS NULL OR tenant_id = isp.current_tenant_id() OR isp.is_platform_staff());
GRANT SELECT, INSERT ON isp.audit_log TO isp_app;
-- isp-migrate records first-run administration (creating the first platform
-- admin). FORCE RLS applies to the owner too, so it needs its own policy.
CREATE POLICY audit_insert_migrator ON isp.audit_log FOR INSERT TO isp_migrator WITH CHECK (true);

INSERT INTO isp.schema_version (version) VALUES (4);
