-- Stemic support can deactivate an ISP's staff member or change their role (for example to lock out a
-- compromised account). Owners are out of reach: they stay under the ISP's own control.
INSERT INTO isp.platform_permissions (key, description) VALUES
    ('platform.members.manage', 'Deactivate or change the role of an ISP staff member (never an owner)');

-- Whoever can already manage ISPs keeps the ability to support them.
INSERT INTO isp.platform_staff_permissions (user_id, permission_key, granted_by)
SELECT user_id, 'platform.members.manage', user_id
FROM isp.platform_staff_permissions WHERE permission_key = 'platform.tenants.manage'
ON CONFLICT DO NOTHING;

-- The function below runs as the table owner, whose policies only admit the ISP in context.
CREATE POLICY member_update_migrator ON isp.memberships FOR UPDATE TO isp_migrator
    USING (tenant_id = isp.current_tenant_id()) WITH CHECK (tenant_id = isp.current_tenant_id());

CREATE FUNCTION isp.platform_set_member(p_tenant uuid, p_user uuid, p_role text, p_status text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, isp AS $$
DECLARE
    v_previous text := pg_catalog.current_setting('app.tenant_id', true);
    v_role text;
    v_new_role text;
BEGIN
    IF NOT (isp.has_platform_permission('platform.members.manage')
            AND EXISTS (SELECT 1 FROM isp.users WHERE id = isp.current_user_id() AND mfa_enabled)) THEN
        RETURN 'forbidden';
    END IF;
    IF p_status IS NOT NULL AND p_status NOT IN ('active', 'suspended') THEN RETURN 'invalid'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(p_tenant::text, 1937011369));
    -- The membership policies only admit the ISP in context; the caller has been checked as platform staff.
    PERFORM pg_catalog.set_config('app.tenant_id', p_tenant::text, true);
    SELECT role_key INTO v_role FROM isp.memberships WHERE tenant_id = p_tenant AND user_id = p_user FOR UPDATE;
    IF NOT FOUND THEN
        PERFORM pg_catalog.set_config('app.tenant_id', coalesce(v_previous, ''), true);
        RETURN 'not_found';
    END IF;
    v_new_role := coalesce(p_role, v_role);
    IF v_role = 'owner' OR v_new_role = 'owner' THEN
        PERFORM pg_catalog.set_config('app.tenant_id', coalesce(v_previous, ''), true);
        RETURN 'owner';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM isp.roles WHERE key = v_new_role) THEN
        PERFORM pg_catalog.set_config('app.tenant_id', coalesce(v_previous, ''), true);
        RETURN 'invalid';
    END IF;
    UPDATE isp.memberships SET role_key = v_new_role, status = coalesce(p_status, status)
    WHERE tenant_id = p_tenant AND user_id = p_user;
    IF p_status = 'suspended' OR v_new_role <> v_role THEN
        UPDATE isp.sessions SET revoked_at = now()
        WHERE user_id = p_user AND tenant_id = p_tenant AND revoked_at IS NULL;
    END IF;
    PERFORM pg_catalog.set_config('app.tenant_id', coalesce(v_previous, ''), true);
    RETURN 'ok';
END
$$;

REVOKE ALL ON FUNCTION isp.platform_set_member(uuid, uuid, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION isp.platform_set_member(uuid, uuid, text, text) TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (58);
