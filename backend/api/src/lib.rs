//! Stemic ISP API: platform foundation (Phase 1B).
//!
//! Modular monolith. This crate holds the HTTP layer and persistence; pure
//! rules live in `isp-domain` and cryptography in `isp-secrets`.

pub mod audit;
pub mod auth;
pub mod billing_clock;
pub mod client_ip;
pub mod config;
pub mod daraja;
pub mod db;
pub mod error;
pub mod host;
pub mod hotspot_reader;
pub mod invitation_mail;
pub mod journal;
pub mod middleware;
pub mod mpesa_c2b;
pub mod mpesa_receipts;
pub mod mpesa_sealer;
pub mod mpesa_status;
pub mod network_incidents;
pub mod outbox;
pub mod radius;
pub mod radius_coa;
pub mod radius_disconnect;
pub mod router_config;
pub mod router_manager;
pub mod routes;
pub mod secrets_store;
pub mod sms;
pub mod sms_notices;
pub mod state;
pub mod ticket_escalation;
pub mod voucher_expiry;

use axum::extract::DefaultBodyLimit;
use axum::routing::{get, patch, post, put};
use axum::{middleware as axum_middleware, Extension, Router};

use crate::routes::{
    auth as auth_routes, billing, billing_settings, customers, direct_members, expenses, health,
    invitations, journal as journal_routes, mpesa, mpesa_callbacks,
    mpesa_receipts as mpesa_receipt_routes, phone, plans, platform, platform_staff,
    platform_support, platform_team, portal, refunds, reports, reversal, routers, settlement,
    sms as sms_routes, sms_campaigns, subscriptions, support_portal, tenant, voucher_voids,
    vouchers, wireguard,
};
use crate::state::AppState;

/// Embedded migrations (also used by `isp-migrate`).
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

pub fn app(state: AppState) -> Router {
    let api = Router::new()
        .route("/auth/login", post(auth_routes::login))
        .route("/auth/logout", post(auth_routes::logout))
        .route("/invitations/register", post(invitations::register))
        .route("/invitations/accept", post(invitations::accept))
        .route("/invitations/preview", post(invitations::preview))
        .route(
            "/invitations",
            get(invitations::list_staff).post(invitations::invite_staff),
        )
        .route("/invitations/{id}/revoke", post(invitations::revoke_staff))
        .route("/invitations/{id}/resend", post(invitations::resend_staff))
        .route(
            "/platform/tenant-invitations",
            get(invitations::list_platform).post(invitations::invite_owner),
        )
        .route(
            "/platform/tenant-invitations/{id}/resend",
            post(invitations::resend_platform),
        )
        .route(
            "/platform/tenant-invitations/{id}/revoke",
            post(invitations::revoke_platform),
        )
        .route(
            "/platform/tenants/{id}/owner-invitation",
            post(invitations::recover_owner),
        )
        .route("/auth/me", get(auth_routes::me))
        .route("/auth/tenant", post(auth_routes::select_tenant))
        .route("/auth/mfa/setup", post(auth_routes::mfa_setup))
        .route("/auth/mfa/enable", post(auth_routes::mfa_enable))
        .route("/auth/mfa/verify", post(auth_routes::mfa_verify))
        .route("/auth/password", post(auth_routes::change_password))
        .route("/auth/profile", patch(auth_routes::update_profile))
        .route("/auth/phone/code", post(phone::send_code))
        .route("/auth/phone/verify", post(phone::verify_code))
        .route("/platform/overview", get(platform::overview))
        .route(
            "/platform/readiness",
            get(routes::platform_health::readiness),
        )
        .route("/platform/health", get(routes::platform_health::health))
        .route(
            "/platform/backups",
            get(routes::platform_backups::get).post(routes::platform_backups::request),
        )
        .route("/host", get(routes::hosts::whoami))
        .route("/address", get(routes::hosts::mine))
        .route("/online", get(routes::online::list))
        .route("/online/{session}/end", post(routes::online::end_session))
        .route(
            "/blocked-devices",
            get(routes::online::blocked).post(routes::online::block),
        )
        .route(
            "/blocked-devices/{id}",
            axum::routing::delete(routes::online::unblock),
        )
        .route("/platform/host-settings", get(routes::hosts::settings))
        .route(
            "/platform/tenants/{id}/sms-credits",
            get(routes::sms_credits::get).post(routes::sms_credits::change),
        )
        .route(
            "/platform/tenants/{id}/hosts",
            get(routes::hosts::list).post(routes::hosts::add),
        )
        .route(
            "/platform/tenants/{id}/hosts/{host}",
            axum::routing::delete(routes::hosts::remove),
        )
        .route("/platform/tenants", get(platform::list_tenants))
        .route(
            "/platform/tenants/direct",
            post(direct_members::create_tenant_with_owner),
        )
        .route(
            "/platform/tenants/{id}/owner-sign-in",
            post(direct_members::give_owner_sign_in),
        )
        .route("/platform/tenants/{id}", patch(platform::update_tenant))
        .route(
            "/platform/tenants/{id}/contact",
            patch(platform::update_contact),
        )
        .route(
            "/platform/tenants/{id}/members",
            get(platform_support::tenant_members),
        )
        .route(
            "/platform/tenants/{id}/members/{user_id}",
            patch(platform_support::update_tenant_member),
        )
        .route(
            "/platform/tenants/{id}/audit",
            get(platform_support::tenant_audit),
        )
        .route(
            "/platform/tenants/{id}/accounts",
            get(platform_support::tenant_accounts),
        )
        .route(
            "/platform/tenants/{id}/journal/entries",
            get(platform_support::tenant_entries),
        )
        .route("/platform/audit", get(platform_support::platform_audit))
        .route(
            "/platform/permissions",
            get(platform_staff::list_permissions),
        )
        .route(
            "/platform/staff",
            get(platform_staff::list_staff).post(platform_staff::create_staff),
        )
        .route("/platform/staff/{id}", patch(platform_staff::update_staff))
        .route("/platform/team", get(platform_team::get_team))
        .route(
            "/platform/team/members/{id}",
            put(platform_team::update_member),
        )
        .route(
            "/platform/team/members/{id}/leave",
            post(platform_team::start_leave).delete(platform_team::end_leave),
        )
        .route(
            "/platform/team/schedule/{day}",
            put(platform_team::update_day),
        )
        .route(
            "/platform/staff/{id}/reset-password",
            post(platform_staff::reset_staff_password),
        )
        .route("/dashboard/summary", get(routes::dashboard::summary))
        .route("/org", get(tenant::org))
        .route("/users", get(tenant::list_users))
        .route("/users/direct", post(direct_members::create_member))
        .route(
            "/users/{user_id}/reset-password",
            post(direct_members::reset_member_password),
        )
        .route("/users/{user_id}", patch(tenant::update_user))
        .route("/roles", get(tenant::list_roles))
        .route("/audit", get(tenant::list_audit))
        .route(
            "/accounts",
            get(journal_routes::list_accounts).post(journal_routes::create_account),
        )
        .route(
            "/journal/entries",
            get(journal_routes::list_entries).post(journal_routes::post_entry),
        )
        .route("/expenses", get(expenses::list).post(expenses::create))
        .route("/expenses/{id}/void", post(expenses::void))
        .route(
            "/inventory/categories",
            get(routes::inventory::list_categories).post(routes::inventory::save_category),
        )
        .route(
            "/inventory/categories/{id}",
            axum::routing::put(routes::inventory::save_category),
        )
        .route(
            "/inventory/suppliers",
            get(routes::inventory::list_suppliers).post(routes::inventory::save_supplier),
        )
        .route(
            "/inventory/suppliers/{id}",
            axum::routing::put(routes::inventory::save_supplier),
        )
        .route(
            "/inventory/items",
            get(routes::inventory::list_items).post(routes::inventory::save_item),
        )
        .route(
            "/inventory/items/{id}",
            axum::routing::put(routes::inventory::save_item),
        )
        .route(
            "/compensations",
            get(routes::compensations::list).post(routes::compensations::apply),
        )
        .route(
            "/compensations/preview",
            post(routes::compensations::preview),
        )
        .route("/inventory/stock", get(routes::inventory::stock))
        .route("/inventory/report", get(routes::inventory::report))
        .route(
            "/inventory/movements",
            get(routes::inventory::movements).post(routes::inventory::record_movement),
        )
        .route(
            "/leads",
            get(routes::leads::list).post(routes::leads::create),
        )
        .route("/leads/{id}", put(routes::leads::update))
        .route("/promises", get(routes::promises::list))
        .route("/promises/{id}/cancel", post(routes::promises::cancel))
        .route(
            "/customers/{id}/promises",
            get(routes::promises::for_customer).post(routes::promises::create),
        )
        .route(
            "/expenses/reminders",
            get(expenses::list_reminders).post(expenses::create_reminder),
        )
        .route(
            "/expenses/reminders/{id}",
            post(expenses::set_reminder_active),
        )
        .route(
            "/journal/entries/{entry_id}/reverse",
            post(journal_routes::reverse_entry),
        )
        .route(
            "/services",
            get(plans::get_services).put(plans::put_services),
        )
        .route("/plans", get(plans::list).post(plans::create))
        .route("/plans/hotspot-sales", get(plans::hotspot_sales))
        .route("/plans/customer-counts", get(plans::customer_counts))
        .route("/plans/batch-speed", post(plans::batch_speed))
        .route("/plans/{id}", patch(plans::update))
        .route("/plans/{id}/retire", post(plans::retire))
        .route(
            "/plans/{id}/routers",
            get(plans::get_routers).put(plans::put_routers),
        )
        .route(
            "/tickets",
            get(routes::tickets::list).post(routes::tickets::create),
        )
        .route(
            "/tickets/categories",
            get(routes::tickets::categories).put(routes::tickets::save_category),
        )
        .route("/readiness", get(routes::readiness::get))
        .route(
            "/customers/{id}/disconnect",
            post(routes::radius_service::disconnect_customer),
        )
        .route(
            "/customers/{id}/access-secret",
            post(routes::radius_service::issue_secret),
        )
        .route("/network/incidents", get(routes::network_incidents::list))
        .route(
            "/network/incidents/{id}/acknowledge",
            post(routes::network_incidents::acknowledge),
        )
        .route(
            "/network/incidents/{id}/ticket",
            post(routes::network_incidents::ticket),
        )
        .route("/tickets/summary", get(routes::tickets::summary))
        .route(
            "/tickets/sla",
            get(routes::ticket_sla::get).put(routes::ticket_sla::put),
        )
        .route(
            "/tickets/portal-settings",
            get(support_portal::get_settings).put(support_portal::put_settings),
        )
        .route("/tickets/{id}/callback", get(support_portal::callback))
        .route("/public/support/{slug}", get(support_portal::page))
        .route(
            "/public/support/{slug}/verify",
            post(support_portal::request_code),
        )
        .route(
            "/public/support/{slug}/verify/confirm",
            post(support_portal::confirm_code),
        )
        .route(
            "/public/support/{slug}/tickets",
            post(support_portal::create_ticket),
        )
        .route(
            "/public/support/{slug}/tickets/mine",
            post(support_portal::my_tickets),
        )
        .route(
            "/public/support/{slug}/tickets/view",
            post(support_portal::view_ticket),
        )
        .route(
            "/public/support/{slug}/tickets/reply",
            post(support_portal::reply),
        )
        .route(
            "/public/support/{slug}/tickets/recover",
            post(support_portal::recover),
        )
        .route(
            "/tickets/{id}",
            get(routes::tickets::detail).patch(routes::tickets::update),
        )
        .route("/tickets/{id}/messages", post(routes::tickets::message))
        .route("/tickets/{id}/assign", post(routes::tickets::assign))
        .route("/customers", get(customers::list).post(customers::create))
        .route("/customers/import", post(routes::customer_import::import))
        .route(
            "/customers/{id}",
            get(customers::get).patch(customers::update),
        )
        .route("/customers/{id}/messages", get(customers::recent_messages))
        .route("/customers/{id}/suspend", post(customers::suspend))
        .route("/customers/{id}/reactivate", post(customers::reactivate))
        .route("/customers/{id}/close", post(customers::close))
        .route("/customers/{id}/erase", post(customers::erase))
        .route("/customers/{id}/payments", post(billing::record_payment))
        .route("/customers/{id}/wallet", get(billing::get_wallet))
        .route(
            "/customers/{id}/wallet/movements",
            get(billing::list_movements),
        )
        .route(
            "/customers/{id}/wallet/adjustments",
            post(billing::adjust_wallet),
        )
        .route(
            "/billing/settings",
            get(billing_settings::get_settings).put(billing_settings::put_settings),
        )
        .route(
            "/portal-settings",
            get(portal::get_settings).put(portal::put_settings),
        )
        .route("/public/portal/{slug}", get(portal::public_page))
        .route(
            "/sms/settings",
            get(sms_routes::get_settings).put(sms_routes::put_settings),
        )
        .route(
            "/mpesa/settings",
            get(mpesa::get_settings).put(mpesa::put_settings),
        )
        .route(
            "/mpesa/credentials/{environment}",
            put(mpesa::put_credentials),
        )
        .route("/mpesa/initiator/{environment}", put(mpesa::put_initiator))
        .route(
            "/mpesa/certificate/{environment}",
            put(mpesa::put_certificate),
        )
        .route(
            "/mpesa/blocked-numbers",
            get(routes::stk_blocks::list).post(routes::stk_blocks::add),
        )
        .route(
            "/mpesa/blocked-numbers/{phone}",
            axum::routing::delete(routes::stk_blocks::remove),
        )
        .route("/mpesa/callbacks", get(mpesa_callbacks::get_status))
        .route(
            "/mpesa/callbacks/allowed-ips",
            put(mpesa_callbacks::put_allowed_ips),
        )
        .route(
            "/mpesa/callbacks/{environment}/token",
            post(mpesa_callbacks::rotate_token),
        )
        .route(
            "/mpesa/callbacks/{environment}/register",
            post(mpesa_callbacks::register_urls),
        )
        .route("/mpesa/stk", get(portal::list_stk))
        .route("/mpesa/receipts", get(mpesa_receipt_routes::list_receipts))
        .route(
            "/mpesa/receipts/{id}",
            get(mpesa_receipt_routes::get_receipt),
        )
        .route(
            "/mpesa/receipts/{id}/verify",
            post(mpesa_receipt_routes::verify_receipt),
        )
        .route(
            "/mpesa/receipts/{id}/assign",
            post(mpesa_receipt_routes::assign_receipt),
        )
        .route(
            "/mpesa/receipts/{id}/hold",
            post(mpesa_receipt_routes::hold_receipt),
        )
        .route(
            "/mpesa/receipts/{id}/release",
            post(mpesa_receipt_routes::release_receipt),
        )
        .route(
            "/mpesa/receipts/{id}/dismiss",
            post(mpesa_receipt_routes::dismiss_receipt),
        )
        .route(
            "/mpesa/reconciliation",
            get(mpesa_receipt_routes::get_reconciliation),
        )
        .route(
            "/mpesa/conflicts",
            get(mpesa_receipt_routes::list_conflicts),
        )
        .route(
            "/mpesa/conflicts/{id}/resolve",
            post(mpesa_receipt_routes::resolve_conflict),
        )
        .route(
            "/sms/templates",
            get(sms_campaigns::list_templates).post(sms_campaigns::create_template),
        )
        .route(
            "/sms/templates/{id}",
            axum::routing::delete(sms_campaigns::delete_template),
        )
        .route(
            "/sms/campaigns",
            get(sms_campaigns::list_campaigns).post(sms_campaigns::create_campaign),
        )
        .route("/sms/provider", put(sms_routes::put_provider))
        .route("/sms/test", post(sms_routes::send_test))
        .route("/sms/opt-outs", put(sms_routes::put_opt_out))
        .route("/sms/messages", get(sms_routes::list_messages))
        .route("/sms/messages/{id}/resend", post(sms_routes::resend_failed))
        .route(
            "/agents",
            get(vouchers::list_agents).post(vouchers::create_agent),
        )
        .route("/agents/{id}/float", post(vouchers::top_up))
        .route("/agents/{id}/statement", get(vouchers::agent_statement))
        .route(
            "/agents/{id}/batches",
            get(vouchers::list_batches).post(vouchers::create_batch),
        )
        .route(
            "/agents/{id}/batches/{batch}/vouchers",
            get(vouchers::list_batch_vouchers),
        )
        .route(
            "/agents/{id}/batches/{batch}/voids",
            post(voucher_voids::request_void),
        )
        .route("/agents/{id}/voids", get(voucher_voids::list_voids))
        .route("/voids/{id}/approve", post(voucher_voids::approve_void))
        .route("/voids/{id}/reject", post(voucher_voids::reject_void))
        .route("/voids/{id}/cancel", post(voucher_voids::cancel_void))
        .route(
            "/public/portal/{slug}/vouchers/redeem",
            post(vouchers::redeem),
        )
        .route("/public/portal/{slug}/orders", post(portal::create_order))
        .route("/public/portal/{slug}/orders/{id}", get(portal::get_order))
        .route(
            "/public/portal/{slug}/orders/{id}/pay",
            post(portal::pay).get(portal::stk_status),
        )
        .route(
            "/public/portal/{slug}/orders/{id}/access-code",
            post(portal::access_code),
        )
        .route(
            "/public/portal/{slug}/orders/{id}/mock-pay",
            post(portal::mock_pay),
        )
        .route("/reports/billing", get(reports::billing_report))
        .route("/reports/billing/daily", get(reports::daily_collections))
        .route(
            "/reports/billing/hotspot-by-plan",
            get(reports::hotspot_by_plan),
        )
        .route("/reports/billing/vouchers", get(reports::voucher_report))
        .route("/data-integrity", get(routes::data_integrity::report))
        .route("/remote-access", get(routes::remote_access::list))
        .route("/reports/renewals", get(routes::renewals::list))
        .route("/reports/usage", get(routes::usage::list))
        .route("/reports/churn", get(routes::renewals::churn))
        .route("/reports/mpesa", get(routes::report_export::mpesa_report))
        .route("/reports/export/{kind}", get(routes::report_export::export))
        .route("/payments", get(billing::list_payments))
        .route("/payments/{id}/reverse", post(reversal::reverse_payment))
        .route("/periods/{id}/refund", post(refunds::refund_period))
        .route("/periods/{id}/refund-preview", get(refunds::preview))
        .route(
            "/customers/{id}/subscription",
            get(subscriptions::get_subscription).post(subscriptions::create_subscription),
        )
        .route(
            "/subscriptions/{id}/next-plan",
            put(subscriptions::set_next_plan),
        )
        .route(
            "/subscriptions/{id}/cancel",
            post(subscriptions::cancel_subscription),
        )
        .route(
            "/subscriptions/{id}/invoices",
            post(subscriptions::issue_invoice),
        )
        .route("/customers/{id}/settle", post(settlement::settle))
        .route("/subscriptions/{id}/periods", get(settlement::list_periods))
        .route("/invoices", get(subscriptions::list_invoices))
        .route("/invoices/{id}", get(subscriptions::get_invoice))
        .route("/invoices/{id}/void", post(subscriptions::void_invoice))
        .route("/routers", get(routers::list).post(routers::register))
        .route("/routers/{id}", get(routers::get).patch(routers::update))
        .route("/routers/{id}/radius-preview", get(routers::radius_preview))
        .route(
            "/routers/{id}/disconnect-target",
            put(routers::put_disconnect_target),
        )
        .route(
            "/routers/{id}/observation",
            get(router_manager::observation),
        )
        .route("/routers/{id}/health", get(router_manager::health))
        .route(
            "/routers/{id}/test-connection",
            post(router_manager::test_connection),
        )
        .route(
            "/routers/{id}/credentials",
            put(routers::rotate_credentials),
        )
        .route(
            "/hotspot-remember",
            get(routes::hotspot_remember::get).put(routes::hotspot_remember::put),
        )
        .route(
            "/hotspot-remember/forget-all",
            post(routes::hotspot_remember::forget_all),
        )
        .route("/hotspot-login-page", get(routes::hotspot_login_page::get))
        .route(
            "/hotspot-trial",
            get(routes::hotspot_trial::get).put(routes::hotspot_trial::put),
        )
        .route("/routers/{id}/retire", post(routers::retire))
        .route(
            "/routers/{id}/writes",
            get(routes::router_writes::get).put(routes::router_writes::set),
        )
        .route(
            "/routers/{id}/copy-plans",
            post(routes::router_plans::copy_plans),
        )
        .route(
            "/routers/{id}/setup-preview",
            post(routes::router_setup_preview::setup_preview),
        )
        .route(
            "/routers/{id}/hotspot-setup-script",
            post(routes::router_changes::setup_script),
        )
        .route(
            "/routers/{id}/management-script",
            post(routes::router_changes::management_script),
        )
        .route(
            "/routers/{id}/maintenance-script",
            post(routes::router_changes::maintenance_script),
        )
        .route(
            "/routers/{id}/hotspot-changes",
            get(routes::router_changes::list).post(routes::router_changes::preview),
        )
        .route(
            "/routers/{id}/hotspot-changes/{run}",
            get(routes::router_changes::detail),
        )
        .route(
            "/routers/{id}/hotspot-changes/{run}/approve",
            post(routes::router_changes::approve),
        )
        .route(
            "/routers/{id}/hotspot-changes/{run}/cancel",
            post(routes::router_changes::cancel),
        )
        .route(
            "/routers/{id}/wireguard",
            get(wireguard::current).post(wireguard::replace),
        )
        .route("/routers/{id}/wireguard/revoke", post(wireguard::revoke))
        .route("/secrets", get(journal_routes::list_secrets))
        .route("/secrets/{name}", put(journal_routes::put_secret))
        .layer(axum_middleware::from_fn_with_state(
            state.clone(),
            middleware::require_same_origin,
        ));

    // Safaricom's servers post here. They send no browser Origin, so this
    // route sits outside the same-origin check; the token and address checks
    // in the handler protect it instead.
    let callbacks = Router::new()
        .route(
            "/api/public/pay-callbacks/{tenant_id}/{token}/confirmation",
            post(mpesa_callbacks::confirmation)
                .layer(DefaultBodyLimit::max(crate::mpesa_c2b::MAX_BODY_BYTES)),
        )
        .route(
            "/api/public/pay-callbacks/{tenant_id}/{token}/validation",
            post(mpesa_callbacks::validation)
                .layer(DefaultBodyLimit::max(crate::mpesa_c2b::MAX_BODY_BYTES)),
        )
        .route(
            "/api/public/pay-callbacks/{tenant_id}/{token}/stk/{request_id}",
            post(mpesa_callbacks::stk_result)
                .layer(DefaultBodyLimit::max(crate::mpesa_c2b::MAX_BODY_BYTES)),
        )
        .route("/api/internal/tls-ask", get(routes::hosts::tls_ask))
        .route(
            "/api/internal/radius/account",
            post(routes::radius_service::account).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/internal/radius/authorize",
            post(routes::radius::authorize).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/public/pay-callbacks/{tenant_id}/{token}/status/{request_id}",
            post(mpesa_callbacks::status_result)
                .layer(DefaultBodyLimit::max(crate::mpesa_c2b::MAX_BODY_BYTES)),
        );

    Router::new()
        .route("/health/live", get(health::live))
        .route("/health/ready", get(health::ready))
        .merge(callbacks)
        .nest("/api", api)
        .layer(axum_middleware::from_fn(middleware::security_headers))
        .layer(Extension(state.config.trusted_proxies.clone()))
        .with_state(state)
}
