// Thin fetch wrapper. The session lives in an HttpOnly cookie that scripts
// cannot read; requests are same-origin through the Vite proxy (dev) or the
// reverse proxy (production).

import { notify, notifyApiFailure } from './ui'

export class ApiError extends Error {
  constructor(public status: number, public code: string, message: string) {
    super(message)
  }
}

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
    throw new ApiError(0, 'unreachable', 'Could not reach the server.')
  }
  if (response.status === 204) return undefined as T
  const payload: unknown = await response.json().catch(() => null)
  if (!response.ok) {
    const error = payload as { error?: string; message?: string } | null
    const code = error?.error ?? 'error'
    notifyApiFailure(method, path, response.status, code)
    const text = response.status === 503
      ? 'The server is busy. Try again in a moment.'
      : error?.message ?? response.statusText
    throw new ApiError(response.status, code, text)
  }
  return payload as T
}
