//! The Docker FreeRADIUS configuration and the API must agree on what each message carries.
//! Hotspot accounting is recorded per device, so the accounting message has to name it.

const REST: &str = include_str!("../../../deploy/docker/radius/stemic_rest");

fn block<'a>(name: &str) -> &'a str {
    let start = REST.find(&format!("    {name} {{")).expect("block present");
    let rest = &REST[start..];
    &rest[..rest.find("    }\n").expect("block closed")]
}

#[test]
fn authorize_and_accounting_both_carry_the_device_address_and_router_name() {
    for name in ["authorize", "accounting"] {
        let body = block(name);
        assert!(
            body.contains(r#""calling_station_id":"%{json_encode:Calling-Station-Id}""#),
            "{name} must send calling_station_id"
        );
        assert!(
            body.contains(r#""nas_identifier":"%{json_encode:NAS-Identifier}""#),
            "{name} must send nas_identifier"
        );
    }
}
