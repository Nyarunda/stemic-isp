-- A text to the support line when a site goes down and when it is back. It reuses the support
-- escalation number and the ISP's SMS switch; this only adds the notice kind.
ALTER TABLE isp.sms_notices DROP CONSTRAINT sms_notices_kind_check;
ALTER TABLE isp.sms_notices ADD CONSTRAINT sms_notices_kind_check CHECK (kind IN (
    'payment_receipt', 'hotspot_pass', 'test',
    'invoice_due', 'invoice_overdue', 'subscription_expiry', 'mpesa_alert',
    'ticket_escalation', 'network_alert'));

INSERT INTO isp.schema_version (version) VALUES (51);
