-- Inventory, part 2: stock movements. Every change to a quantity is a row that is never edited or removed;
-- an item's quantity is the sum of its movements. A mistake is put right with a count correction, not by
-- changing history. The API refuses a movement that would take an item below zero.

CREATE TABLE isp.inventory_movements (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    item_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('purchase', 'return', 'issue', 'damaged', 'count_up', 'count_down')),
    delta integer NOT NULL CHECK (delta <> 0 AND abs(delta) <= 1000000),
    unit_cost_minor bigint CHECK (unit_cost_minor IS NULL OR unit_cost_minor BETWEEN 0 AND 1000000000),
    supplier_id uuid,
    reference text NOT NULL DEFAULT '' CHECK (length(reference) <= 60),
    note text NOT NULL DEFAULT '' CHECK (length(note) <= 200),
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, item_id) REFERENCES isp.inventory_items (tenant_id, id),
    FOREIGN KEY (tenant_id, supplier_id) REFERENCES isp.inventory_suppliers (tenant_id, id),
    -- The sign follows the kind, and only a purchase carries a cost or a supplier.
    CONSTRAINT inventory_movement_sign CHECK (
        (kind IN ('purchase', 'return', 'count_up') AND delta > 0)
        OR (kind IN ('issue', 'damaged', 'count_down') AND delta < 0)),
    CONSTRAINT inventory_movement_purchase_only CHECK (
        kind = 'purchase' OR (unit_cost_minor IS NULL AND supplier_id IS NULL))
);
CREATE INDEX inventory_movements_item_idx ON isp.inventory_movements (tenant_id, item_id, created_at DESC);
CREATE INDEX inventory_movements_time_idx ON isp.inventory_movements (tenant_id, created_at DESC);
ALTER TABLE isp.inventory_movements ENABLE ROW LEVEL SECURITY;
ALTER TABLE isp.inventory_movements FORCE ROW LEVEL SECURITY;
CREATE POLICY inventory_movements_select ON isp.inventory_movements FOR SELECT TO isp_app
    USING (tenant_id = isp.current_tenant_id());
CREATE POLICY inventory_movements_insert ON isp.inventory_movements FOR INSERT TO isp_app
    WITH CHECK (tenant_id = isp.current_tenant_id() AND created_by = isp.current_user_id());
GRANT SELECT, INSERT ON isp.inventory_movements TO isp_app;
CREATE TRIGGER inventory_movements_append_only
    BEFORE UPDATE OR DELETE ON isp.inventory_movements
    FOR EACH ROW EXECUTE FUNCTION isp.reject_mutation();

INSERT INTO isp.schema_version(version) VALUES (65);
