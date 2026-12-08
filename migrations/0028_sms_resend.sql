-- SMS slice 2: staff can send a failed notice again. A tenant session may move
-- only its own failed notice back to queued; every other change stays with the
-- worker. Column grants from 0025 already cover state, attempts, next_attempt_at
-- and last_error.
CREATE POLICY sms_notices_resend ON isp.sms_notices FOR UPDATE TO isp_app
    USING (tenant_id = isp.current_tenant_id() AND state = 'failed')
    WITH CHECK (tenant_id = isp.current_tenant_id() AND state = 'queued');

INSERT INTO isp.schema_version (version) VALUES (28);
