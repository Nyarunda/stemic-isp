-- Inventory, part 1: what an ISP keeps in stock. Categories, suppliers and items. Quantities are not stored
-- here; they come from the stock movements added next, so a count can always be traced.

INSERT INTO isp.permissions (key, description) VALUES
    ('inventory.read', 'View stock items, suppliers and stock levels'),
    ('inventory.manage', 'Add and change stock items, suppliers and stock movements');
INSERT INTO isp.role_permissions (role_key, permission_key)
SELECT r, 'inventory.read' FROM unnest(ARRAY['owner','admin','finance','technician','viewer']) r;
INSERT INTO isp.role_permissions (role_key, permission_key)
SELECT r, 'inventory.manage' FROM unnest(ARRAY['owner','admin','technician']) r;

CREATE TABLE isp.inventory_categories (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 80),
    active boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, name)
);
CREATE TABLE isp.inventory_suppliers (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 120),
    phone text NOT NULL DEFAULT '' CHECK (length(phone) <= 30),
    email text NOT NULL DEFAULT '' CHECK (length(email) <= 120),
    notes text NOT NULL DEFAULT '' CHECK (length(notes) <= 200),
    active boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, name)
);
CREATE TABLE isp.inventory_items (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 120),
    sku text NOT NULL DEFAULT '' CHECK (length(sku) <= 40),
    unit text NOT NULL DEFAULT 'pcs' CHECK (length(btrim(unit)) BETWEEN 1 AND 12),
    category_id uuid,
    supplier_id uuid,
    reorder_level integer NOT NULL DEFAULT 0 CHECK (reorder_level BETWEEN 0 AND 1000000),
    notes text NOT NULL DEFAULT '' CHECK (length(notes) <= 200),
    active boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, name),
    FOREIGN KEY (tenant_id, category_id) REFERENCES isp.inventory_categories (tenant_id, id),
    FOREIGN KEY (tenant_id, supplier_id) REFERENCES isp.inventory_suppliers (tenant_id, id)
);
CREATE UNIQUE INDEX inventory_items_sku ON isp.inventory_items (tenant_id, lower(sku)) WHERE sku <> '';

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['inventory_categories', 'inventory_suppliers', 'inventory_items'] LOOP
        EXECUTE format('ALTER TABLE isp.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE isp.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY %I ON isp.%I FOR SELECT TO isp_app USING (tenant_id = isp.current_tenant_id())', t || '_select', t);
        EXECUTE format('CREATE POLICY %I ON isp.%I FOR INSERT TO isp_app WITH CHECK (tenant_id = isp.current_tenant_id())', t || '_insert', t);
        EXECUTE format('CREATE POLICY %I ON isp.%I FOR UPDATE TO isp_app USING (tenant_id = isp.current_tenant_id()) WITH CHECK (tenant_id = isp.current_tenant_id())', t || '_update', t);
        EXECUTE format('GRANT SELECT, INSERT ON isp.%I TO isp_app', t);
    END LOOP;
END $$;
GRANT UPDATE (name, active) ON isp.inventory_categories TO isp_app;
GRANT UPDATE (name, phone, email, notes, active) ON isp.inventory_suppliers TO isp_app;
GRANT UPDATE (name, sku, unit, category_id, supplier_id, reorder_level, notes, active) ON isp.inventory_items TO isp_app;

INSERT INTO isp.schema_version(version) VALUES (64);
