import { reactive } from 'vue'
type Kind = 'success' | 'error' | 'warning'
type Notice = 'saved' | 'created' | 'invited' | 'updated' | 'failed' | 'busy' | 'invitationConfig' | 'rateLimit' | 'invitationRevoked' | 'invitationFailed'
  | 'codeSent' | 'verified' | 'codeInvalid' | 'verificationExpired' | 'smsUnavailable' | 'requestSent' | 'replySent' | 'keyIssued'
  | 'requestClosed' | 'openLimit' | 'copied' | 'copyFailed' | 'removedFromDevice' | 'accessKeyInvalid'
  | 'signInFailed' | 'originBlocked' | 'unreachable'
  | 'mfaInvalid' | 'mfaSetupFailed'
  | 'badRequest' | 'unauthenticated' | 'forbidden' | 'notFound' | 'conflict' | 'loadFailed'
  | 'incidentAcknowledged' | 'incidentTicket'
  | 'staffCreated' | 'permissionsSaved' | 'staffSuspended' | 'staffReactivated' | 'passwordReset'
const messages: Record<Notice, string> = {
  saved:'Changes saved.', created:'Record created.', invited:'Invitation recorded.', updated:'Update completed.',
  failed:'The action could not be completed. Check the form and try again.',
  busy:'The server is busy. Try again in a moment.',
  invitationConfig:'Invitation delivery is not configured.',
  rateLimit:'Too many requests. Try again later.',
  invitationRevoked:'Invitation revoked.', invitationFailed:'Invitation recorded, but delivery failed.',
  codeSent:'Verification code sent.', verified:'Number verified.', codeInvalid:'That code is not valid. Ask for a new one.',
  verificationExpired:'Verification expired. Verify your number again.', smsUnavailable:'Text verification is not available right now.',
  requestSent:'Request submitted.', replySent:'Reply sent.', keyIssued:'New access key issued.',
  requestClosed:'This request is closed. Open a new one.', openLimit:'You already have the maximum number of open requests.',
  copied:'Copied.', copyFailed:'Could not copy. Select the text and copy it.', removedFromDevice:'Removed from this device.',
  accessKeyInvalid:'That access key is not valid for this request.',
  signInFailed:'Sign-in failed. Check your details and try again.',
  originBlocked:'This address is not allowed to sign in. Open the app at its configured address.',
  unreachable:'Could not reach the server. Check your connection and try again.',
  mfaInvalid:'That code is not valid.',
  mfaSetupFailed:'Could not start two-step setup. Try again.',
  badRequest:'Check the details and try again.',
  unauthenticated:'Your session ended. Sign in again.',
  forbidden:'You do not have permission to do that.',
  notFound:'That record was not found.',
  conflict:'That conflicts with something already saved. Refresh and try again.',
  loadFailed:'Could not load this page. Try again.',
  incidentAcknowledged:'Incident acknowledged.', incidentTicket:'Ticket opened for the incident.',
  staffCreated:'Staff member created.', permissionsSaved:'Permissions updated.', staffSuspended:'Staff member suspended.',
  staffReactivated:'Staff member reactivated.', passwordReset:'New temporary password issued.',
}
function preference(key: string, fallback: string) { try { return localStorage.getItem(key) ?? fallback } catch { return fallback } }
function persist(key: string, value: string) { try { localStorage.setItem(key,value) } catch { /* Optional preference. */ } }
export const ui = reactive({ theme: preference('stemic-theme','light') === 'dark' ? 'dark' : 'light', sound: preference('stemic-sound','on') !== 'off', toasts: [] as { id:number; kind:Kind; text:string }[] })
export function applyTheme() { document.documentElement.dataset.theme = ui.theme }
export function toggleTheme() { ui.theme = ui.theme === 'light' ? 'dark' : 'light'; persist('stemic-theme',ui.theme); applyTheme() }
export function toggleSound() { ui.sound = !ui.sound; persist('stemic-sound',ui.sound ? 'on':'off') }
let audio: AudioContext | undefined
let activated = false
export function activateAudio(event: Event) {
  if (!event.isTrusted) return
  activated = true
  if (!ui.sound) return
  try { audio ??= new AudioContext(); void audio.resume().catch(() => {}) } catch { /* Audio unavailable. */ }
}
function tone(kind: Kind) {
  if (!activated || !ui.sound || !audio || audio.state !== 'running') return
  try {
    const oscillator = audio.createOscillator(); const gain = audio.createGain(); const now = audio.currentTime
    oscillator.type = 'sine'; oscillator.frequency.setValueAtTime(kind === 'success' ? 660 : 330,now)
    oscillator.frequency.setValueAtTime(kind === 'success' ? 880 : 220,now + .075)
    gain.gain.setValueAtTime(.0001,now); gain.gain.exponentialRampToValueAtTime(.035,now+.015); gain.gain.exponentialRampToValueAtTime(.0001,now+.16)
    oscillator.connect(gain); gain.connect(audio.destination); oscillator.start(now); oscillator.stop(now+.17)
  } catch { /* Audio is optional. */ }
}
let sequence=0
export function dismiss(id:number) { const index=ui.toasts.findIndex(t=>t.id===id); if(index>=0)ui.toasts.splice(index,1) }
// Only fixed catalogue messages are accepted. Never pass server bodies or user data.
export function notify(kind:Kind, notice:Notice) {
  const text=messages[notice]
  if (!text || ui.toasts.some(t=>t.text===text)) return
  const id=++sequence
  if(ui.toasts.length>=4)ui.toasts.shift()
  ui.toasts.push({id,kind,text}); tone(kind)
  window.setTimeout(()=>dismiss(id),kind==='error'?9000:4500)
}

/** Map a failed request to a fixed toast. Never shows the server body. */
export function notifyApiFailure(method: string, path: string, status: number, code: string) {
  // Being signed out is a normal answer to the start-up session check, not an error to announce.
  if (path === '/auth/me' && status === 401) return
  // A window that is open already shows the specific message beside the field, so a second generic
  // toast for a refused form (400) or a conflict (409) only repeats it.
  // If the window shows no message of its own a moment later, the toast still appears.
  if ((status === 400 || status === 409) && typeof document !== 'undefined' && document.querySelector('dialog[open].app-dialog')) {
    const notice: Notice = status === 400 ? 'badRequest' : 'conflict'
    window.setTimeout(() => { if (!document.querySelector('dialog[open].app-dialog .error-text')) notify('error', notice) }, 150)
    return
  }
  if (code === 'invitation_delivery_not_configured') return notify('error', 'invitationConfig')
  if (code === 'bad_origin') return notify('error', 'originBlocked')
  if (path.startsWith('/auth/login') && status < 500) return notify('error', 'signInFailed')
  if (path.startsWith('/auth/mfa/setup')) return notify('error', 'mfaSetupFailed')
  if (path.startsWith('/auth/mfa/') && status < 500) return notify('error', 'mfaInvalid')
  if (status === 401) return notify('error', 'unauthenticated')
  if (status === 403) return notify('error', 'forbidden')
  if (status === 404) return notify('error', 'notFound')
  if (status === 409) return notify('error', 'conflict')
  if (status === 429) return notify('warning', 'rateLimit')
  if (status === 503) return notify('error', 'busy')
  if (status >= 500) return notify('error', method === 'GET' ? 'loadFailed' : 'failed')
  if (status === 400) return notify('error', 'badRequest')
  notify('error', method === 'GET' ? 'loadFailed' : 'failed')
}
