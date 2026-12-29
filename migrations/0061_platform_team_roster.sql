-- The platform team's own roster: who is on which shift, who is on leave, and who covers or takes forwarded
-- calls on each weekday. This belongs to the platform (our own support staff), not to any ISP, so there is no
-- tenant_id and only platform staff can see or change it.

CREATE TABLE isp.platform_shifts (
    user_id uuid PRIMARY KEY REFERENCES isp.users (id),
    shift text NOT NULL DEFAULT 'day' CHECK (shift IN ('day', 'night')),
    title text NOT NULL DEFAULT '' CHECK (length(title) <= 60),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE isp.platform_leave (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES isp.users (id),
    starts_on date NOT NULL,
    -- Empty means until someone ends it.
    ends_on date,
    note text NOT NULL DEFAULT '' CHECK (length(note) <= 120),
    cancelled_at timestamptz,
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (ends_on IS NULL OR ends_on >= starts_on)
);
CREATE INDEX platform_leave_user_idx ON isp.platform_leave (user_id, starts_on DESC);

-- One row per weekday (0 = Sunday): who is off, who takes forwarded calls, who covers other duties.
CREATE TABLE isp.platform_oncall_days (
    day_of_week integer PRIMARY KEY CHECK (day_of_week BETWEEN 0 AND 6),
    off_user_id uuid REFERENCES isp.users (id),
    forward_to_user_id uuid REFERENCES isp.users (id),
    cover_user_id uuid REFERENCES isp.users (id),
    notes text NOT NULL DEFAULT '' CHECK (length(notes) <= 120),
    updated_by uuid REFERENCES isp.users (id),
    updated_at timestamptz NOT NULL DEFAULT now()
);

ALTER TABLE isp.platform_shifts ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.platform_shifts FORCE ROW LEVEL SECURITY;
ALTER TABLE isp.platform_leave ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.platform_leave FORCE ROW LEVEL SECURITY;
ALTER TABLE isp.platform_oncall_days ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.platform_oncall_days FORCE ROW LEVEL SECURITY;

CREATE POLICY platform_shifts_all ON isp.platform_shifts FOR ALL TO isp_app
    USING (isp.is_platform_staff()) WITH CHECK (isp.is_platform_staff());
CREATE POLICY platform_leave_all ON isp.platform_leave FOR ALL TO isp_app
    USING (isp.is_platform_staff()) WITH CHECK (isp.is_platform_staff());
CREATE POLICY platform_oncall_all ON isp.platform_oncall_days FOR ALL TO isp_app
    USING (isp.is_platform_staff()) WITH CHECK (isp.is_platform_staff());

GRANT SELECT, INSERT, UPDATE ON isp.platform_shifts TO isp_app;
GRANT SELECT, INSERT ON isp.platform_leave TO isp_app;
GRANT UPDATE (cancelled_at) ON isp.platform_leave TO isp_app;
GRANT SELECT, INSERT, UPDATE ON isp.platform_oncall_days TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (61);
