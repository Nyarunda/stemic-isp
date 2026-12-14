// Public support page (T3a API). No sign-in: a customer verifies a mobile number
// by SMS and keeps a private access key per request. Numbers, codes, grants and
// access keys are never logged and never put into toasts.
import { api, ApiError } from './api'
import { notify } from './ui'

export interface SupportCategory { id: string; name: string }
export interface SupportPage {
  display_name: string; care_phone: string; notice: string
  categories: SupportCategory[]; verification_available: boolean
}
export interface SupportTicketSummary {
  number: number; subject: string; status: string; category: string
  created_at: string; updated_at: string; can_reply: boolean
}
export interface SupportMessage { from: 'you' | 'support'; body: string; created_at: string }
export interface SupportTicketView { ticket: SupportTicketSummary; messages: SupportMessage[] }
export interface SavedRequest { number: number; token: string }
export interface SupportSettings {
  public_enabled: boolean; sms_daily_budget: number; max_sms_daily_budget: number
  sms_available: boolean; slug: string | null
}

const base = (slug: string) => `/public/support/${encodeURIComponent(slug)}`

export function loadPage(slug: string) { return api<SupportPage>('GET', base(slug)) }
export function requestCode(slug: string, phone: string) {
  return api<{ challenge_id: string; expires_in_seconds: number }>('POST', `${base(slug)}/verify`, { phone })
}
export function confirmCode(slug: string, challengeId: string, code: string) {
  return api<{ grant: string; expires_in_seconds: number }>('POST', `${base(slug)}/verify/confirm`, { challenge_id: challengeId, code })
}
export function createRequest(slug: string, body: { grant: string; category_id: string; subject: string; message: string; idempotency_key: string }) {
  return api<{ number: number; access_token?: string; already_created?: boolean }>('POST', `${base(slug)}/tickets`, body)
}
export function myRequests(slug: string, grant: string) {
  return api<{ items: SupportTicketSummary[] }>('POST', `${base(slug)}/tickets/mine`, { grant })
}
export function viewRequest(slug: string, number: number, token: string) {
  return api<SupportTicketView>('POST', `${base(slug)}/tickets/view`, { number, access_token: token })
}
export function replyToRequest(slug: string, number: number, token: string, message: string, key: string) {
  return api<{ ok: boolean; already_sent?: boolean }>('POST', `${base(slug)}/tickets/reply`, { number, access_token: token, message, idempotency_key: key })
}
export function recoverAccess(slug: string, grant: string, number: number) {
  return api<{ number: number; access_token: string }>('POST', `${base(slug)}/tickets/recover`, { grant, number })
}

/** True when the error says the verified-number grant is missing or expired. */
export function verificationExpired(e: unknown): boolean {
  return e instanceof ApiError && e.code === 'verification_required'
}

/** Shows a fixed toast for the failures every public action shares. Returns true if handled. */
export function toastCommonFailure(e: unknown): boolean {
  if (!(e instanceof ApiError)) { notify('error', 'failed'); return true }
  if (verificationExpired(e)) { notify('warning', 'verificationExpired'); return true }
  // 429 and 503 are already announced by the API client.
  return e.status === 429 || e.status === 503
}

// ----- requests remembered on this device (optional, removable) -----
const storeKey = (slug: string) => `stemic-support:${slug}`

function validSaved(value: unknown): value is SavedRequest {
  if (typeof value !== 'object' || value === null) return false
  const entry = value as Record<string, unknown>
  return typeof entry.number === 'number' && Number.isInteger(entry.number) && typeof entry.token === 'string' && entry.token.length > 0 && entry.token.length <= 64
}

export function loadSaved(slug: string): SavedRequest[] {
  try {
    const raw = localStorage.getItem(storeKey(slug))
    const list: unknown = raw ? JSON.parse(raw) : []
    return Array.isArray(list) ? list.filter(validSaved).slice(0, 20) : []
  } catch { return [] }
}

function writeSaved(slug: string, list: SavedRequest[]) {
  try { localStorage.setItem(storeKey(slug), JSON.stringify(list.slice(0, 20))) } catch { /* Remembering is optional. */ }
}

export function rememberRequest(slug: string, entry: SavedRequest) {
  writeSaved(slug, [entry, ...loadSaved(slug).filter(item => item.number !== entry.number)])
}

export function forgetRequest(slug: string, number: number) {
  writeSaved(slug, loadSaved(slug).filter(item => item.number !== number))
}

export async function copyText(text: string) {
  try { await navigator.clipboard.writeText(text); notify('success', 'copied') } catch { notify('warning', 'copyFailed') }
}

export function statusLabel(status: string): string {
  const labels: Record<string, string> = {
    open: 'Received', in_progress: 'Being worked on', pending_customer: 'Waiting for your reply',
    resolved: 'Resolved', closed: 'Closed',
  }
  return labels[status] ?? status.replaceAll('_', ' ')
}
