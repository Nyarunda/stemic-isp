// Staff ticket API contract, including the T4 SLA fields.
export const statuses = ['open', 'in_progress', 'pending_customer', 'resolved', 'closed'] as const
export const priorities = ['low', 'normal', 'high', 'urgent'] as const
export type TicketStatus = typeof statuses[number]
export type TicketPriority = typeof priorities[number]
export interface Ticket {
  id: string; number: number; subject: string; status: TicketStatus; priority: TicketPriority
  category_id: string; customer_id: string | null; router_id: string | null
  subscription_id: string | null; order_id: string | null; assignee_user_id: string | null
  source: 'staff' | 'portal' | 'system'; revision: number; updated_at: string; created_at: string
  first_responded_at: string | null; resolved_at: string | null; closed_at: string | null
  reopened_count: number
  first_response_due_at?: string; resolution_due_at?: string; escalation_level?: number
  sla_state?: SlaState
}
export type SlaState = 'ok' | 'at_risk' | 'breached' | 'paused' | 'done'
export interface SlaTarget {
  priority: TicketPriority; first_response_minutes: number; resolution_minutes: number
  default_first_response_minutes: number; default_resolution_minutes: number
}
export interface SlaSettings { targets: SlaTarget[]; escalation_phone: string | null; incident_tickets: boolean }
const slaWords: Record<SlaState, string> = { ok: 'On time', at_risk: 'Due soon', breached: 'Late', paused: 'Paused', done: 'Done' }
export function slaText(state: SlaState | undefined): string { return state ? slaWords[state] : '' }
export function slaBadge(state: SlaState | undefined): string {
  return state === 'breached' ? 'badge-destructive' : state === 'at_risk' ? 'badge-warning' : state === 'ok' ? 'badge-success' : 'badge-outline'
}
/** "4 h", "1 d 2 h", "30 min": a target length for people. */
export function minutesText(minutes: number): string {
  if (minutes < 60) return `${minutes} min`
  if (minutes < 1440) return minutes % 60 ? `${Math.floor(minutes / 60)} h ${minutes % 60} min` : `${minutes / 60} h`
  const days = Math.floor(minutes / 1440)
  const rest = Math.round((minutes % 1440) / 60)
  return rest ? `${days} d ${rest} h` : `${days} d`
}
export interface TicketCategory { id: string; name: string; active: boolean; default_priority: TicketPriority; sort_order: number }
export interface TicketMessage { id: string; author_kind: string; author_user_id: string | null; visibility: 'public' | 'internal'; body: string; created_at: string }
export interface TicketEvent { id: string; kind: string; from_value: string | null; to_value: string | null; actor_user_id: string | null; created_at: string }
export interface TicketDetail { ticket: Ticket; messages: TicketMessage[]; events: TicketEvent[] }
export interface TicketPage { items: Ticket[]; total: number; limit: number; offset: number }
export interface TicketSummary { by_status: Record<string, number>; by_priority: Record<string, number>; by_assignee: Record<string, number>; overdue: number; sla_available: boolean }
export function label(value: string): string { return value.replaceAll('_', ' ') }
export function nextStatuses(ticket: Ticket, manager: boolean): TicketStatus[] {
  const choices: Record<TicketStatus, TicketStatus[]> = {
    open: ['in_progress', 'pending_customer', 'resolved'],
    in_progress: ['pending_customer', 'resolved', 'open'],
    pending_customer: ['in_progress', 'resolved'],
    resolved: ['closed', 'open'],
    closed: manager && ticket.closed_at && Date.now() - Date.parse(ticket.closed_at) <= 30 * 86400000 ? ['open'] : [],
  }
  return [ticket.status, ...choices[ticket.status]]
}
