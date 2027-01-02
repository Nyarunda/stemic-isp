use isp_api::config::Config;
use isp_api::state::AppState;
use sqlx::postgres::PgPoolOptions;
use std::{error::Error, net::SocketAddr, time::Duration};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env()?;
    let max_connections: u32 = std::env::var("DB_MAX_CONNECTIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16);
    let statement_timeout =
        isp_api::db::statement_timeout_ms(std::env::var("DB_STATEMENT_TIMEOUT_MS").ok().as_deref());
    let pool = PgPoolOptions::new()
        .after_connect(move |conn, _meta| {
            Box::pin(async move {
                // Fixed number from our own parser, never request input.
                sqlx::query(&format!("SET statement_timeout = {statement_timeout}"))
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .max_connections(max_connections)
        .min_connections(0)
        .acquire_timeout(Duration::from_secs(2))
        .idle_timeout(Duration::from_secs(60))
        .connect_lazy(&config.database_url)?;

    let bind = config.bind.clone();
    tracing::info!(?config, "starting Stemic ISP API");
    let mut state = AppState::new(pool.clone(), config);
    // Outbound calls to Safaricom exist only when the deployment names a public
    // address for this system and at least one Safaricom address. Production
    // calls stay refused regardless (see isp_api::daraja).
    match isp_api::daraja::DarajaConfig::from_env() {
        Ok(Some(daraja)) => {
            let transport = isp_api::daraja::HttpTransport::new(
                daraja,
                pool.clone(),
                state.config.keyring.clone(),
                // Reads the owner's stored initiator login and certificate when a status
                // question is sent. Nothing sends one yet; production stays refused.
                Some(std::sync::Arc::new(
                    isp_api::mpesa_sealer::StoredSealer::new(
                        pool.clone(),
                        state.config.keyring.clone(),
                    ),
                )),
            )?;
            state.daraja = std::sync::Arc::new(transport);
            tracing::info!("Safaricom client configured (sandbox calls only)");
        }
        Ok(None) => {}
        Err(message) => return Err(message.into()),
    }
    let app = isp_api::app(state.clone());
    let listener = TcpListener::bind(&bind).await?;
    // One bounded indexed batch per interval; no extra process or service.
    let expiry_pool = pool.clone();
    let expiry_worker = tokio::spawn(async move {
        let period = Duration::from_secs(300);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if let Err(error) = isp_api::routes::invitations::audit_expiry(&expiry_pool).await {
                tracing::warn!(%error, "invitation expiry audit batch failed");
            }
        }
    });
    // Renewal clock: one bounded pass a minute; idempotent and safe on two instances.
    let clock_pool = pool.clone();
    let clock_worker = tokio::spawn(async move {
        let period = Duration::from_secs(60);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            match isp_api::billing_clock::run_once(&clock_pool).await {
                Ok(report) if report.failed > 0 => {
                    tracing::warn!(?report, "billing clock pass had failures");
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "billing clock pass failed"),
            }
        }
    });
    // SMS notices: a bounded pass every ten seconds; does nothing while SMS is off.
    let sms_state = state.clone();
    let sms_worker = tokio::spawn(async move {
        let period = Duration::from_secs(10);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_scan: Option<tokio::time::Instant> = None;
        loop {
            tick.tick().await;
            // Reminders are scanned for every fifteen minutes; sending is every pass.
            if last_scan.is_none_or(|at| at.elapsed() >= Duration::from_secs(900)) {
                last_scan = Some(tokio::time::Instant::now());
                if let Err(error) = isp_api::sms_notices::queue_reminders(&sms_state).await {
                    tracing::warn!(%error, "SMS reminder scan failed");
                }
            }
            if let Err(error) = isp_api::sms_notices::run_once(&sms_state).await {
                tracing::warn!(%error, "SMS notice pass failed");
            }
        }
    });
    // Instant disconnects stay off unless the operator turns the worker on.
    let disconnect_state = state.clone();
    let disconnect_worker = if std::env::var("RADIUS_DISCONNECT_WORKER").as_deref() == Ok("1") {
        Some(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                if let Err(error) = isp_api::radius_disconnect::run_pass(&disconnect_state).await {
                    tracing::warn!(%error, "disconnect pass failed");
                }
            }
        }))
    } else {
        None
    };
    // Expire unredeemed vouchers whose batch has run out; one bounded pass every ten minutes.
    let voucher_state = state.clone();
    let voucher_worker = tokio::spawn(async move {
        let period = Duration::from_secs(600);
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(30),
            period,
        );
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if let Err(error) = isp_api::voucher_expiry::expire_due(&voucher_state).await {
                tracing::warn!(%error, "voucher expiry pass failed");
            }
        }
    });
    // SLA escalation: raises tickets past their target, once per level; a bounded
    // pass every five minutes.
    let sla_state = state.clone();
    let sla_worker = tokio::spawn(async move {
        let period = Duration::from_secs(300);
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(90),
            period,
        );
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if let Err(error) = isp_api::ticket_escalation::run(&sla_state).await {
                tracing::warn!(%error, "ticket escalation pass failed");
            }
        }
    });
    // Network incidents from router health data already stored: read-only, no
    // router contact; a bounded pass every minute.
    let incident_state = state.clone();
    let incident_worker = tokio::spawn(async move {
        let period = Duration::from_secs(60);
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(45),
            period,
        );
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if let Err(error) = isp_api::network_incidents::run(&incident_state).await {
                tracing::warn!(%error, "network incident pass failed");
            }
        }
    });
    // Public support security records (codes, grants, rate and request keys) are
    // removed after their retention; one bounded pass every hour.
    let support_state = state.clone();
    let support_worker = tokio::spawn(async move {
        let period = Duration::from_secs(3600);
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(120),
            period,
        );
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if let Err(error) = isp_api::routes::support_portal::cleanup(&support_state).await {
                tracing::warn!(%error, "public support cleanup failed");
            }
        }
    });
    // M-Pesa receipts: verified production receipts are matched and allocated,
    // failures back off and park for staff. A bounded pass every thirty seconds;
    // does nothing while no receipt exists.
    let receipt_state = state.clone();
    let receipt_worker = tokio::spawn(async move {
        let period = Duration::from_secs(30);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if isp_api::routes::portal::expire_stk(&receipt_state.pool)
                .await
                .is_err()
            {
                tracing::warn!("STK expiry sweep failed");
            }
            if let Err(error) = isp_api::mpesa_receipts::run_once(&receipt_state).await {
                tracing::warn!(%error, "M-Pesa receipt pass failed");
            }
            // Asks Safaricom about pending receipts; does nothing unless a
            // transport that can really send is configured.
            if let Err(error) = isp_api::mpesa_status::request_statuses(
                &receipt_state.pool,
                receipt_state.daraja.as_ref(),
            )
            .await
            {
                tracing::warn!(%error, "M-Pesa status pass failed");
            }
        }
    });
    tracing::info!(address = %bind, "listening");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    expiry_worker.abort();
    let _ = expiry_worker.await;
    clock_worker.abort();
    let _ = clock_worker.await;
    voucher_worker.abort();
    let _ = voucher_worker.await;
    support_worker.abort();
    let _ = support_worker.await;
    sla_worker.abort();
    let _ = sla_worker.await;
    incident_worker.abort();
    let _ = incident_worker.await;
    sms_worker.abort();
    let _ = sms_worker.await;
    if let Some(worker) = disconnect_worker {
        worker.abort();
        let _ = worker.await;
    }
    receipt_worker.abort();
    let _ = receipt_worker.await;
    pool.close().await;
    Ok(())
}

/// Resolves on Ctrl-C (all platforms) or SIGTERM (Linux, Docker, systemd),
/// so production stops drain in-flight requests instead of being killed.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "Ctrl-C handler failed");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "SIGTERM handler failed");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutdown signal received; draining connections");
}
