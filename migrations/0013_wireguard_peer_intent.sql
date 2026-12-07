-- Desired-state control plane only. No host networking side effects.
-- A dedicated overlay /16 is reserved for this installation; validate it
-- against the deployment routing table before enabling a future executor.
-- A transactional counter, not a sequence: failed inserts and rolled-back
-- rotations must never burn addresses. Only the trigger owner may use it.
CREATE TABLE isp.wireguard_allocator (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    next_offset integer NOT NULL CHECK (next_offset BETWEEN 2 AND 65535)
);
INSERT INTO isp.wireguard_allocator (next_offset) VALUES (2);
REVOKE ALL ON isp.wireguard_allocator FROM PUBLIC, isp_app;

CREATE TABLE isp.wireguard_peers (
    tenant_id uuid NOT NULL,
    router_id uuid NOT NULL,
    id uuid NOT NULL,
    public_key bytea NOT NULL UNIQUE
        CHECK (octet_length(public_key) = 32 AND public_key <> decode(repeat('00',32),'hex')),
    tunnel_ip inet NOT NULL UNIQUE
        CHECK (family(tunnel_ip)=4 AND masklen(tunnel_ip)=32
               AND tunnel_ip <<= inet '100.96.0.0/16'
               AND tunnel_ip NOT IN (inet '100.96.0.0', inet '100.96.0.1', inet '100.96.255.255')),
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES isp.users(id),
    revoked_at timestamptz,
    PRIMARY KEY (tenant_id,id),
    FOREIGN KEY (tenant_id,router_id) REFERENCES isp.routers(tenant_id,id)
);
-- This row lock is held through COMMIT. A duplicate key or other constraint
-- failure rolls back the allocation along with the peer insert.
CREATE FUNCTION isp.allocate_wireguard_address() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,isp AS $$
DECLARE v_offset integer;
BEGIN
    UPDATE isp.wireguard_allocator SET next_offset=next_offset+1
    WHERE singleton AND next_offset <= 65534
    RETURNING next_offset-1 INTO v_offset;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'tunnel address pool exhausted' USING ERRCODE='2200H';
    END IF;
    NEW.tunnel_ip := inet '100.96.0.0' + v_offset::bigint;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION isp.allocate_wireguard_address() FROM PUBLIC;
CREATE TRIGGER wireguard_allocate_before_insert
BEFORE INSERT ON isp.wireguard_peers
FOR EACH ROW EXECUTE FUNCTION isp.allocate_wireguard_address();

CREATE UNIQUE INDEX wireguard_one_current_peer ON isp.wireguard_peers(tenant_id,router_id)
    WHERE revoked_at IS NULL;
CREATE INDEX wireguard_peer_history ON isp.wireguard_peers(tenant_id,router_id,created_at DESC);
ALTER TABLE isp.wireguard_peers ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.wireguard_peers FORCE ROW LEVEL SECURITY;
CREATE POLICY wireguard_peer_read ON isp.wireguard_peers FOR SELECT TO isp_app
    USING (tenant_id=isp.current_tenant_id());
CREATE POLICY wireguard_peer_insert ON isp.wireguard_peers FOR INSERT TO isp_app
    WITH CHECK (tenant_id=isp.current_tenant_id() AND created_by=isp.current_user_id() AND revoked_at IS NULL
        AND EXISTS (SELECT 1 FROM isp.routers r WHERE r.tenant_id=wireguard_peers.tenant_id
            AND r.id=wireguard_peers.router_id AND r.retired_at IS NULL));
CREATE POLICY wireguard_peer_revoke ON isp.wireguard_peers FOR UPDATE TO isp_app
    USING (tenant_id=isp.current_tenant_id() AND revoked_at IS NULL)
    WITH CHECK (tenant_id=isp.current_tenant_id() AND revoked_at IS NOT NULL);
GRANT SELECT ON isp.wireguard_peers TO isp_app;
GRANT INSERT (tenant_id,router_id,id,public_key,created_by) ON isp.wireguard_peers TO isp_app;
GRANT UPDATE (revoked_at) ON isp.wireguard_peers TO isp_app;

-- Retirement invalidates any current desired peer in the same transaction.
-- SECURITY INVOKER preserves the tenant policy and runtime privileges.
CREATE FUNCTION isp.revoke_retired_router_peer() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,isp AS $$
BEGIN
    UPDATE isp.wireguard_peers SET revoked_at=clock_timestamp()
    WHERE tenant_id=NEW.tenant_id AND router_id=NEW.id AND revoked_at IS NULL;
    RETURN NEW;
END
$$;
CREATE TRIGGER router_retirement_revokes_peer
AFTER UPDATE OF retired_at ON isp.routers
FOR EACH ROW WHEN (OLD.retired_at IS NULL AND NEW.retired_at IS NOT NULL)
EXECUTE FUNCTION isp.revoke_retired_router_peer();

INSERT INTO isp.schema_version(version) VALUES (13);
