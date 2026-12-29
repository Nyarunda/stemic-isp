-- Who sends an ISP's texts: the ISP's own provider login (default) or the platform's provider
-- (an ISP that buys texts from the platform). The platform's own login lives in the server's
-- environment, never in the database. The agreed price per text and a note are for the platform's
-- own records; nothing is charged from them.

ALTER TABLE isp.sms_credit_accounts
    ADD COLUMN source text NOT NULL DEFAULT 'own' CHECK (source IN ('own', 'platform')),
    ADD COLUMN agreed_price_minor integer CHECK (agreed_price_minor IS NULL OR agreed_price_minor BETWEEN 0 AND 100000),
    ADD COLUMN note text NOT NULL DEFAULT '' CHECK (length(note) <= 200);
GRANT UPDATE (source, agreed_price_minor, note) ON isp.sms_credit_accounts TO isp_app;

INSERT INTO isp.schema_version (version) VALUES (55);
