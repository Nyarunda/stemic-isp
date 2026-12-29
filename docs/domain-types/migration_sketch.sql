-- Migration sketch for router_jobs and hotspot access intents.
-- NOT an applied migration. Coordinate the next free version number
-- (currently expected >= 0027) before implementation.
-- All tables use forced RLS, composite tenant FKs, and least-privilege grants.
-- No secrets, raw MACs, credentials, or unredacted router replies.

-- ---------------------------------------------------------------------------
-- router_jobs (aligns with phase-3d2b10 proposed table)
-- ---------------------------------------------------------------------------

CREATE TABLE isp.router_jobs (
    tenant_id          uuid NOT NULL,
    job_id             uuid NOT NULL,
    router_id          uuid NOT NULL,
    kind               text NOT NULL,
    state              text NOT NULL,
    due_at             timestamptz NOT NULL,
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now(),
    idempotency_key    text NOT NULL,
    payload_digest     text NOT NULL,
    attempt_count      integer NOT NULL DEFAULT 0,
    retry_deadline     timestamptz,
    claim_id           uuid,
    worker_incarnation uuid,
    lease_deadline     timestamptz,
    claim_generation   bigint,
    router_revision    bigint,
    trust_revision     bigint,
    pin_digest         text,
    last_outcome       jsonb,
    correlation_id     uuid,
    PRIMARY KEY (tenant_id, job_id),
    FOREIGN KEY (tenant_id, router_id)
        REFERENCES isp.routers (tenant_id, router_id)
);

CREATE UNIQUE INDEX router_jobs_pending_dedup
    ON isp.router_jobs (tenant_id, router_id, idempotency_key)
    WHERE state IN ('queued', 'leased', 'retry_wait');

CREATE INDEX router_jobs_due
    ON isp.router_jobs (tenant_id, due_at)
    WHERE state IN ('queued', 'retry_wait');

ALTER TABLE isp.router_jobs ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.router_jobs FORCE ROW LEVEL SECURITY;

CREATE TABLE isp.hotspot_access_intents (
    tenant_id          uuid NOT NULL,
    intent_id          uuid NOT NULL,
    pass_id            uuid NOT NULL,
    source_type        text NOT NULL,
    source_id          uuid NOT NULL,
    router_id          uuid NOT NULL,
    binding_revision   bigint NOT NULL,
    managed_object_id  text NOT NULL,
    duration_seconds   integer NOT NULL,
    device_limit       smallint NOT NULL,
    redeem_by          timestamptz NOT NULL,
    state              text NOT NULL,
    activated_at       timestamptz,
    ends_at            timestamptz,
    created_at         timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, intent_id),
    UNIQUE (tenant_id, pass_id),
    FOREIGN KEY (tenant_id, pass_id)
        REFERENCES isp.hotspot_passes (tenant_id, pass_id),
    FOREIGN KEY (tenant_id, router_id)
        REFERENCES isp.routers (tenant_id, router_id)
);

ALTER TABLE isp.hotspot_access_intents ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.hotspot_access_intents FORCE ROW LEVEL SECURITY;
