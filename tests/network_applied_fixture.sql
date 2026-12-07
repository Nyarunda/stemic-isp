-- Disposable database at schema 15, before migration 0016.
INSERT INTO isp.tenants(id,slug,display_name) VALUES
 ('00000000-0000-0000-0000-000000000101','wg-test-a','WG A'),
 ('00000000-0000-0000-0000-000000000102','wg-test-b','WG B');
INSERT INTO isp.users(id,email,display_name,password_hash) VALUES
 ('00000000-0000-0000-0000-000000000201','wg-fixture@example.test','Fixture','$argon2id$fixture');
INSERT INTO isp.tenant_data_keys(tenant_id,version,wrapped_key,kek_version)
 SELECT id,1,decode('01','hex'),1 FROM isp.tenants;
INSERT INTO isp.secrets(tenant_id,id,name,ciphertext,dek_version)
 VALUES
 ('00000000-0000-0000-0000-000000000101',gen_random_uuid(),'router.00000000-0000-0000-0000-000000000301',decode('01','hex'),1),
 ('00000000-0000-0000-0000-000000000102',gen_random_uuid(),'router.00000000-0000-0000-0000-000000000302',decode('01','hex'),1),
 ('00000000-0000-0000-0000-000000000101',gen_random_uuid(),'router.00000000-0000-0000-0000-000000000303',decode('01','hex'),1);
INSERT INTO isp.routers(tenant_id,id,name,management_ip,tls_fingerprint,credential_name,created_by)
 SELECT tenant_id,replace(name,'router.','')::uuid,name,
     CASE WHEN name LIKE '%303' THEN inet '10.0.0.2' ELSE inet '10.0.0.1' END,
     repeat('1',64),name,'00000000-0000-0000-0000-000000000201'
 FROM isp.secrets;
INSERT INTO isp.wireguard_peers(tenant_id,router_id,id,public_key,created_by)
 VALUES
 ('00000000-0000-0000-0000-000000000101','00000000-0000-0000-0000-000000000301','00000000-0000-0000-0000-000000000401',decode(repeat('01',32),'hex'),'00000000-0000-0000-0000-000000000201'),
 ('00000000-0000-0000-0000-000000000102','00000000-0000-0000-0000-000000000302','00000000-0000-0000-0000-000000000402',decode(repeat('02',32),'hex'),'00000000-0000-0000-0000-000000000201');
