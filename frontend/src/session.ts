import { reactive } from 'vue'
import { api, ApiError, type Me } from './api'

// Client-side view of the session, for navigation only. Every permission is
// enforced again by the API; hiding a menu item is not security.
export const session = reactive<{ me: Me | null; loaded: boolean; unavailable: boolean }>({ me: null, loaded: false, unavailable: false })

export async function loadSession(): Promise<Me | null> {
  try {
    session.me = await api<Me>('GET', '/auth/me')
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) {
      session.me = null
    } else {
      // The server is down, restarting or failing: show one generic page, never a blank screen.
      session.unavailable = true
      return null
    }
  }
  session.unavailable = false
  session.loaded = true
  return session.me
}

/** `login` is an email address, mobile number or username. */
export async function login(login: string, password: string): Promise<Me> {
  session.me = await api<Me>('POST', '/auth/login', { login, password })
  return session.me
}

export async function logout(): Promise<void> {
  try {
    await api<void>('POST', '/auth/logout', {})
  } finally {
    session.me = null
  }
}

export async function selectTenant(tenantId: string): Promise<Me> {
  session.me = await api<Me>('POST', '/auth/tenant', { tenant_id: tenantId })
  return session.me
}

export function can(permission: string): boolean {
  return session.me?.active_tenant?.permissions.includes(permission) ?? false
}

export function canPlatform(permission: string): boolean {
  return session.me?.platform_permissions.includes(permission) ?? false
}

/** Email, else username, else mobile number. */
export function loginLabel(me: Me | null): string {
  return me?.email ?? me?.username ?? me?.phone ?? ''
}

/** Where a signed-in user should go next, if anywhere. */
export function nextStep(me: Me): string | null {
  if (me.password_change_required) return '/password'
  if (me.mfa_required || me.mfa_setup_required) return '/mfa'
  if (!me.active_tenant && !me.platform_staff) return '/select-isp'
  return null
}
