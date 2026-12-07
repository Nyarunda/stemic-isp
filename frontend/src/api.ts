// Thin fetch wrapper. The session lives in an HttpOnly cookie that scripts
// cannot read; requests are same-origin through the Vite proxy (dev) or the
// reverse proxy (production).

export class ApiError extends Error {
  constructor(public status: number, public code: string, message: string) {
    super(message)
  }
}

export async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await fetch(`/api${path}`, {
    method,
    credentials: 'same-origin',
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (response.status === 204) return undefined as T
  const payload: unknown = await response.json().catch(() => null)
  if (!response.ok) {
    const error = payload as { error?: string; message?: string } | null
    throw new ApiError(response.status, error?.error ?? 'error', error?.message ?? response.statusText)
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
  user_id: string; email: string | null; phone: string | null; display_name: string; account_status: string
  mfa_enabled: boolean; role: string; membership_status: string; joined_at: string
}
export interface Role { key: string; name: string; description: string; rank: number; requires_mfa: boolean; permissions: string[] }
export interface AuditRow {
  id: string; occurred_at: string; actor_email: string | null; acting_as_platform: boolean
  action: string; outcome: string; target_type: string | null; target_id: string | null; details: Record<string, unknown>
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
  id: string; username: string | null; email: string | null; display_name: string; status: string
  mfa_enabled: boolean; must_change_password: boolean; permissions: string[]; created_at: string
}
export interface StaffCredentials { staff: StaffMember; temporary_password?: string; temporary_password_expires_at: string }
export interface TenantSummary { id: string; slug: string; display_name: string; status: string; created_at: string; members: number }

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
}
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
  retired_at: string | null
  updated_at: string
}
