// Thin fetch wrapper. The session lives in an HttpOnly cookie that scripts
// cannot read; requests are same-origin through the Vite proxy (dev) or the
// reverse proxy (production).

import { notify, notifyApiFailure } from './ui'

export class ApiError extends Error {
  constructor(public status: number, public code: string, message: string) {
    super(message)
  }
}

// When a signed-in person's session has ended, the app sends them to the sign-in page instead of leaving
// every page showing a raw "authentication required" error. Set once by the router.
let sessionEnded: (() => void) | null = null
export function onSessionEnded(handler: () => void) { sessionEnded = handler }

export async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  let response: Response
  try {
    response = await fetch(`/api${path}`, {
      method,
      credentials: 'same-origin',
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
  } catch {
    notify('error', 'unreachable')
    // The toast is the whole message. No text here, so a page never repeats it as a line under the form.
    throw new ApiError(0, 'unreachable', '')
  }
  if (response.status === 204) return undefined as T
  const payload: unknown = await response.json().catch(() => null)
  if (!response.ok) {
    const error = payload as { error?: string; message?: string } | null
    const code = error?.error ?? 'error'
    notifyApiFailure(method, path, response.status, code)
    // A 401 from anywhere but the sign-in steps themselves means the session ended.
    if (response.status === 401 && !path.startsWith('/auth/')) sessionEnded?.()
    const text = response.status === 503
      ? 'The server is busy. Try again in a moment.'
      : error?.message ?? response.statusText
    throw new ApiError(response.status, code, text)
  }
  return payload as T
}

export interface Membership { tenant_id: string; slug: string; name: string; role: string }
export interface ActiveTenant { id: string; slug: string; name: string; role: string; permissions: string[] }
export interface Me {
  user_id: string
  email: string | null
  phone: string | null
  phone_verified: boolean
  sms_enabled: boolean
  username: string | null
  display_name: string
  platform_staff: boolean
  platform_permissions: string[]
  password_change_required: boolean
  mfa_enabled: boolean
  mfa_required: boolean
  mfa_setup_required: boolean
  memberships: Membership[]
  active_tenant: ActiveTenant | null
}
export interface Member {
  user_id: string; email: string | null; phone: string | null; username: string | null; can_reset_password: boolean
  display_name: string; account_status: string
  mfa_enabled: boolean; role: string; membership_status: string; joined_at: string
}
/** Sign-in details handed over once; the password is present only when the server generated it. */
export interface DirectCredentials { user_id: string; username: string; temporary_password: string | null; temporary_password_expires_at: string; tenant_id?: string }
export interface Role { key: string; name: string; description: string; rank: number; requires_mfa: boolean; permissions: string[] }
export interface AuditRow {
  id: string; occurred_at: string; actor_email: string | null; acting_as_platform: boolean
  action: string; outcome: string; target_type: string | null; target_id: string | null; details: Record<string, unknown>
}
export interface Expense {
  id: string; entry_id: string; account_id: string; category: string; method: string; amount_minor: number
  paid_on: string; supplier: string; note: string; recorded_by: string | null; voided: boolean
}
export interface Account { id: string; code: string; name: string; kind: string }
export interface JournalLine { line_no: number; account_id: string; account_code: string; debit_minor: number; credit_minor: number }
export interface JournalEntry {
  id: string; idempotency_key: string; currency: string; memo: string
  reverses_entry_id: string | null; reversed_by: string | null; posted_at: string
  posted_by_email: string | null; lines: JournalLine[]
}
export interface SecretSummary { name: string; dek_version: number; updated_at: string }
export interface PlatformPermissionInfo { key: string; description: string }
export interface StaffMember {
  id: string; username: string | null; email: string | null; phone: string | null; display_name: string; status: string
  mfa_enabled: boolean; must_change_password: boolean; password_changed_at: string; permissions: string[]; created_at: string
}
export interface StaffCredentials { staff: StaffMember; temporary_password?: string; temporary_password_expires_at: string }
export interface PlatformOverview {
  tenants: { total: number; active: number; paused: number; closed: number; pending_owner: number; new_30_days: number; active_without_staff: number }
  invitations: { open: number; expiring_24h: number }
  platform_staff: number
  signups: { month: string; count: number }[]
}
export interface TenantPage { items: TenantSummary[]; total: number; next_cursor: string | null }
export interface TenantSummary { id: string; slug: string; display_name: string; account_no: string; contact_phone: string | null; host: string | null; created_by: string | null; status: string; created_at: string; members: number }

export function formatMinor(minor: number, currency = 'KES'): string {
  const value = (minor / 100).toLocaleString('en-KE', { minimumFractionDigits: 2, maximumFractionDigits: 2 })
  return currency === 'KES' ? `KSh ${value}` : `${currency} ${value}`
}

/** Minor units (cents) as KES with two decimals. */
export function formatKes(minor: number): string {
  const whole = Math.trunc(minor / 100)
  const cents = String(minor % 100).padStart(2, '0')
  return `KES ${whole.toLocaleString('en-KE')}.${cents}`
}

/** A typed amount such as "1500" or "1500.50" as minor units, or null. No floats. */
export function parseKes(text: string): number | null {
  const match = /^(\d{1,7})(?:\.(\d{1,2}))?$/.exec(text.trim())
  if (!match) return null
  return Number(match[1]) * 100 + Number((match[2] ?? '').padEnd(2, '0') || '0')
}

export interface Services { pppoe_enabled: boolean; hotspot_enabled: boolean }
export interface Plan {
  id: string; name: string; kind: 'pppoe' | 'hotspot'; price_minor: number
  period_months: number | null; duration_minutes: number | null
  down_kbps: number; up_kbps: number
  data_cap_mb: number | null; fup_down_kbps: number | null; fup_up_kbps: number | null
  grace_days: number; grace_down_kbps: number | null; grace_up_kbps: number | null
  revision: number; retired_at: string | null; updated_at: string
  /** Live routers the plan is offered at; 0 means not assigned. */
  router_count?: number
}
export interface PlanRouter { id: string; name: string; site: string; retired_at: string | null }
export interface PlanCustomers { plan_id: string; customers: number }
export interface PlanSales { plan_id: string; passes_sold: number; last_sold_at: string | null }
export interface Customer {
  id: string; account_number: string; name: string; phone: string | null; email: string | null
  site: string; notes: string; status: 'active' | 'suspended' | 'closed'; revision: number
  closed_at: string | null; erased_at: string | null; created_at: string; updated_at: string
}

export function formatTime(iso: string): string {
  return new Date(iso).toLocaleString('en-KE', { dateStyle: 'medium', timeStyle: 'short' })
}

export interface Invitation {
  id: string
  tenant_id: string
  email: string
  display_name: string
  role_key: string
  expires_at: string
  accepted_at: string | null
  revoked_at: string | null
  delivery_status: 'pending' | 'development' | 'queued' | 'failed'
}
export interface IssuedInvitation {
  invitation: Invitation
  token?: string
  delivery: Invitation['delivery_status']
}
export interface InvitationPreview {
  tenant_name: string
  email: string
  role: string
  expires_at: string
}
export interface AcceptedInvitation { tenant_id: string; role: string }

export function invitationStatus(invitation: Invitation): string {
  if (invitation.accepted_at) return 'Accepted'
  if (invitation.revoked_at) return 'Revoked'
  if (Date.parse(invitation.expires_at) <= Date.now()) return 'Expired'
  return 'Pending'
}

export interface RouterInventory {
  id: string
  name: string
  site: string
  management_ip: string
  api_port: number
  tls_fingerprint: string
  revision: number
  routeros_major?: number | null
  retired_at: string | null
  updated_at: string
}

export type RouterHealthStatus =
  | 'unknown' | 'stale' | 'unreachable' | 'degraded'
  | 'authentication_failed' | 'tls_failed' | 'healthy'

/** Read-only: the latest stored observation, never a live connection. */
export interface RouterHealth {
  mock_only: boolean
  healthy: boolean
  fresh: boolean
  complete: boolean
  status: RouterHealthStatus
  polling_slowed: boolean
  polling_slow_reason: string | null
}

// ----- billing (Phase 6B) -----
export interface BillingSettings {
  invoice_lead_days: number; max_prepaid_periods: number; finance_adjust_limit_minor: number
  auto_suspend_days: number | null; time_zone: string; tax_mode: 'none' | 'inclusive' | 'exclusive'
  tax_rate_bp: number; tax_name: string; tax_registration: string
}
export interface Wallet { customer_id: string; balance_minor: number; revision: number; updated_at: string }
export interface WalletMovement {
  id: string; kind: string; amount_minor: number; balance_after_minor: number; wallet_revision: number
  payment_id: string | null; settlement_id: string | null; adjustment_id: string | null
  payment_reversal_id: string | null; settlement_reversal_id: string | null; refund_id: string | null
  created_at: string
}
export interface Payment {
  id: string; customer_id: string; amount_minor: number; currency: string; method: string
  external_ref: string | null; received_at: string; recorded_by: string | null; created_at: string
}
export interface Subscription {
  id: string; customer_id: string; plan_id: string; next_plan_id: string | null; status: string
  revision: number; cancelled_at: string | null; created_at: string
}
export interface Invoice {
  id: string; invoice_number: string; customer_id: string; subscription_id: string; sequence_no: number
  kind: string; period_months: number; plan_name: string; price_minor: number
  tax_mode: string; tax_rate_bp: number; tax_name: string
  net_minor: number; tax_minor: number; gross_minor: number
  due_at: string; issued_at: string; voided_at: string | null; void_reason: string | null; settled: boolean
}
export interface ServicePeriod {
  period_id: string; settlement_id: string; starts_at: string; planned_ends_at: string; ends_at: string; grace_days: number
}
export interface RefundPreview {
  period_id: string; days_credited: number; credit_minor: number
  revenue_part_minor: number; tax_part_minor: number; effective_at: string; voids_period: boolean
}

/** One idempotency key per form opening, so a retry of the same submit repeats safely. */
export function newKey(): string {
  return crypto.randomUUID()
}

// ----- hotspot portal (Phase 6D) -----
export interface PortalSettings {
  display_name: string; theme: 'clean' | 'dark' | 'sunrise' | 'forest' | 'classic'
  accent_color: string; care_phone: string; notice: string; enabled: boolean
  advert_image_url?: string; advert_link_url?: string; advert_alt?: string; pause_when_offline?: boolean; devices_per_pass?: number; extra_device_minor?: number
}
export interface PassOffer { id: string; name: string; duration_minutes: number; price_minor: number; down_kbps?: number; up_kbps?: number; device_prices?: number[] }
export interface PortalPage extends PortalSettings { plans: PassOffer[]; sales_paused?: boolean }
export interface HotspotOrder {
  id: string; plan_name: string; duration_minutes: number; gross_minor: number
  status: 'pending' | 'paid'; expires_at: string
}

/** 5000 kbps -> "5 Mbps"; below 1 Mbps it stays in kbps. */
export function formatSpeed(kbps: number): string {
  if (kbps >= 1000) { const m = kbps / 1000; return `${Number.isInteger(m) ? m : m.toFixed(1)} Mbps` }
  return `${kbps} kbps`
}

export function formatDuration(minutes: number): string {
  if (minutes % 1440 === 0) { const d = minutes / 1440; return d === 1 ? '1 day' : `${d} days` }
  if (minutes % 60 === 0) { const h = minutes / 60; return h === 1 ? '1 hour' : `${h} hours` }
  return `${minutes} minutes`
}

export interface HotspotPlanSales { plan_id: string; plan_name: string; passes: number; gross_minor: number; net_minor: number; tax_minor: number }
export interface DailyCollection { day: string; cash_minor: number; mpesa_minor: number; bank_minor: number }
export interface VoucherReport {
  sold_vouchers: number; sales_minor: number; redeemed_vouchers: number; redeemed_net_minor: number
  redeemed_tax_minor: number; released_minor: number; commission_minor: number; expired_vouchers: number
  breakage_minor: number; voided_vouchers: number; voided_minor: number; expected_voided_minor: number; recognised_minor: number; deferred_minor: number; deferred_expected_minor: number
  expected_sales_minor: number; expected_redeemed_net_minor: number; expected_breakage_minor: number
  reconciled: boolean
}
export interface BillingReport {
  revenue_minor: number; tax_minor: number; cash_minor: number; mpesa_minor: number; bank_minor: number
  refunds_minor: number; invoices_issued: number; wallet_liability_minor: number
  outstanding_invoices: number; outstanding_minor: number
}

export interface DashboardSummary {
  customers?: { total: number; active: number; suspended: number; closed: number; new_7_days: number; new_this_month: number; no_pass: number; renewals_due_5_days: number }
  tickets?: {
    open: number; in_progress: number; pending_customer: number; unassigned: number; high_priority: number; late: number
    attention: { id: string; number: number; subject: string; status: string; priority: string; created_at: string; sla_state: 'ok' | 'breached' }[]
  }
  payments?: { days: { day: string; amount_minor: number; count: number }[]; today_minor: number; total_minor: number; month_minor: number; expenses_month_minor: number | null; unpaid_invoices: number; unpaid_minor: number; currency: string }
  routers?: { active: number; retired: number; with_incidents?: number }
  mpesa?: {
    unmatched_test: number; unmatched_live: number; awaiting_test: number; awaiting_live: number
    failed_prompts_7_days: number
  }
}

export interface MpesaReport {
  environment: 'production' | 'sandbox'
  totals: {
    receipts: number; amount_minor: number; verified: number; pending: number; failed: number
    matched: number; matched_amount_minor: number; unmatched: number; held: number; dismissed: number
  }
  days: { day: string; receipts: number; amount_minor: number; matched_amount_minor: number }[]
  waiting_for_staff: { receipts: number; amount_minor: number }
  open_conflicts: number
}
