<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import PortalSheet from '../components/PortalSheet.vue'
import { ApiError, api, formatDuration, formatKes, formatSpeed, newKey, type HotspotOrder, type PassOffer, type PortalPage } from '../api'

// The page a phone sees when it joins an ISP's WiFi. No sign-in; everything
// shown comes from that ISP's own public portal address.
const route = useRoute()
const slug = computed(() => String(route.params.slug))
const page = ref<PortalPage | null>(null)
const missing = ref(false)
const error = ref('')
const choice = ref<PassOffer | null>(null)
// Which window is open: pay for a pass, use a voucher, or get help.
const sheet = ref<'pay' | 'voucher' | 'help' | null>(null)
const phone = ref('')
const busy = ref(false)
const order = ref<HotspotOrder | null>(null)
const voucher = ref('')
const voucherPhone = ref('')
const redeemed = ref<{ plan_name: string; duration_minutes: number } | null>(null)
interface StkView { id: string; order_id: string; state: string; amount_minor: number; phone_hint: string }
const stk = ref<StkView | null>(null)
const accessCode = ref('')
const codeBusy = ref(false)
const codeError = ref('')
let payKey = newKey()
const checking = ref(false)
const polling = ref(false)
const clock = ref(Date.now())
let pollDeadline = 0
let disposed = false
let orderKey = newKey()
let poll: ReturnType<typeof setInterval> | undefined

const palettes: Record<string, { bg: string; card: string; text: string; muted: string; border: string }> = {
  clean: { bg: '#f8fafc', card: '#ffffff', text: '#0f172a', muted: '#64748b', border: '#e2e8f0' },
  dark: { bg: '#0b1120', card: '#111a2e', text: '#f1f5f9', muted: '#94a3b8', border: '#22304d' },
  sunrise: { bg: '#fff7ed', card: '#ffffff', text: '#431407', muted: '#9a5b3b', border: '#fed7aa' },
  forest: { bg: '#f0fdf4', card: '#ffffff', text: '#052e16', muted: '#4d7c5a', border: '#bbf7d0' },
  classic: { bg: '#eef2f7', card: '#ffffff', text: '#1e293b', muted: '#5b6b82', border: '#cbd5e1' },
}
const pending = computed(() => !!order.value && order.value.status !== 'paid' && sheet.value === null)
const style = computed(() => {
  const p = palettes[page.value?.theme ?? 'clean'] ?? palettes.clean!
  return {
    '--bg': p.bg, '--card': p.card, '--text': p.text, '--muted': p.muted, '--line': p.border,
    '--accent': page.value?.accent_color ?? '#0f766e',
  }
})

// The pass name is only worth a line when it says more than the length already shown.
function showName(offer: PassOffer) {
  const name = offer.name.trim().toLowerCase().replace(/s$/, '')
  const length = formatDuration(offer.duration_minutes).toLowerCase().replace(/s$/, '')
  return name !== '' && name !== length && name.replace(/\s+/g, '') !== length.replace(/\s+/g, '')
}
// When the ISP prices extra devices the buyer picks how many; otherwise the limit applies to every pass.
const deviceChoices = computed(() => ((page.value?.extra_device_minor ?? 0) > 0 ? page.value?.devices_per_pass ?? 1 : 1))
const devices = ref(1)
const priceOf = (offer: PassOffer) => offer.device_prices?.[devices.value - 1] ?? offer.price_minor
const devicesText = computed(() => {
  const n = page.value?.devices_per_pass ?? 1
  if (deviceChoices.value > 1) return devices.value === 1 ? '1 device' : `${devices.value} devices`
  return n === 1 ? '1 device' : `Up to ${n} devices`
})

async function load() {
  try {
    page.value = await api<PortalPage>('GET', `/public/portal/${encodeURIComponent(slug.value)}`)
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) missing.value = true
    else error.value = 'This page could not be loaded. Please try again.'
  }
}

function pick(offer: PassOffer) {
  if (busy.value) return
  stopPolling()
  stk.value = null
  payKey = newKey()
  choice.value = offer
  sheet.value = 'pay'
  order.value = null
  error.value = ''
  orderKey = newKey()
}

function openSheet(which: 'voucher' | 'help') {
  if (which === 'voucher') redeemed.value = null
  error.value = ''
  sheet.value = which
}

function stopPolling() {
  if (poll) { clearInterval(poll); poll = undefined }
  polling.value = false
}

const retryable = computed(() => !stk.value || ['expired', 'failed'].includes(stk.value.state))
const orderExpired = computed(() => !!order.value && Date.parse(order.value.expires_at) <= clock.value)

async function refreshOrder() {
  clock.value = Date.now()
  if (polling.value && clock.value >= pollDeadline) { stopPolling(); return }
  if (!order.value || checking.value || disposed || busy.value) return
  const id = order.value.id
  const base = `/public/portal/${encodeURIComponent(slug.value)}/orders/${id}`
  checking.value = true
  try {
    const current = await api<HotspotOrder>('GET', base)
    const payment = await api<StkView | null>('GET', `${base}/pay`)
    if (disposed || order.value?.id !== id || busy.value) return
    order.value = current
    stk.value = payment
    // A payment that lands while the window is closed brings it back, so the code is never missed.
    if (current.status === 'paid') sheet.value = 'pay'
    if (current.status === 'paid' || payment?.state === 'simulated_paid' || payment?.state === 'failed'
      || (orderExpired.value && (!payment || payment.state === 'expired'))) stopPolling()
  } catch {
    // A failed poll is not proof that payment failed.
  } finally {
    checking.value = false
  }
}

async function buy() {
  clock.value = Date.now()
  if (!choice.value || busy.value || checking.value || !retryable.value) return
  stopPolling()
  if (!phone.value.trim()) { error.value = 'Enter your M-Pesa phone number.'; return }
  if (orderExpired.value) { error.value = 'Order expired. Select a pass again.'; return }
  busy.value = true
  error.value = ''
  try {
    const base = `/public/portal/${encodeURIComponent(slug.value)}/orders`
    if (!order.value) {
      order.value = await api<HotspotOrder>('POST', base, {
        plan_id: choice.value.id, phone: phone.value, idempotency_key: orderKey,
        ...(deviceChoices.value > 1 ? { devices: devices.value } : {}),
      })
    }
    // A new attempt is explicit; reuse the key after an ambiguous HTTP error.
    if (stk.value && ['expired', 'failed'].includes(stk.value.state)) payKey = newKey()
    stk.value = null
    stk.value = await api<StkView>('POST', `${base}/${order.value.id}/pay`, { idempotency_key: payKey })
  } catch (e) {
    error.value = e instanceof ApiError && e.status === 429
      ? 'Too many attempts. Please wait and try again.'
      : e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
    if (order.value && !disposed) {
      stopPolling()
      pollDeadline = Date.now() + 15 * 60 * 1000
      polling.value = true
      poll = setInterval(() => void refreshOrder(), 3000)
      void refreshOrder()
    }
  }
}

// The code that connects a paid pass to the WiFi. Asking again gives a new one
// and the old one stops working, until the pass is first used.
async function showCode() {
  if (!order.value || codeBusy.value) return
  codeBusy.value = true
  codeError.value = ''
  try {
    const r = await api<{ code: string }>('POST', `/public/portal/${encodeURIComponent(slug.value)}/orders/${order.value.id}/access-code`)
    accessCode.value = r.code
  } catch (e) {
    codeError.value = e instanceof ApiError && e.status === 409
      ? 'This pass is already in use, or too many new codes were made. Ask the ISP for help.'
      : 'Could not show your code. Please try again.'
  } finally {
    codeBusy.value = false
  }
}

async function redeemVoucher() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    redeemed.value = await api<{ plan_name: string; duration_minutes: number }>(
      'POST', `/public/portal/${encodeURIComponent(slug.value)}/vouchers/redeem`,
      { code: voucher.value, phone: voucherPhone.value })
  } catch (e) {
    error.value = e instanceof ApiError && e.status === 429
      ? 'Too many wrong codes. Please wait a few minutes and try again.'
      : e instanceof ApiError && e.status === 400 ? e.message : 'Could not check the code. Please try again.'
  } finally {
    busy.value = false
  }
}

onMounted(load)
onUnmounted(() => { disposed = true; stopPolling() })
</script>

<template>
  <main class="portal" :style="style">
    <p v-if="missing" class="msg">This WiFi page is not available.</p>
    <p v-else-if="error && !page" class="msg">{{ error }}</p>
    <template v-else-if="page">
      <header class="hero">
        <p class="eyebrow">WiFi</p>
        <h1>{{ page.display_name }}</h1>
        <p class="lead">Pick a pass, pay with M-Pesa, and you are online.</p>
      </header>
      <p v-if="page.notice" class="notice-box">{{ page.notice }}</p>
      <p v-if="page.sales_paused" class="notice-box" role="status">New purchases are paused because the network is down. Please try again soon. If you already have a voucher code you can still use it.</p>
      <component :is="page.advert_link_url ? 'a' : 'div'" v-if="page.advert_image_url" class="advert" :href="page.advert_link_url || undefined" target="_blank" rel="noopener noreferrer sponsored">
        <img :src="page.advert_image_url" :alt="page.advert_alt || 'Advert'" loading="lazy" referrerpolicy="no-referrer" />
      </component>

      <button v-if="pending" type="button" class="resume" @click="sheet = 'pay'">Payment in progress. Tap to continue.</button>

      <section aria-label="Passes">
        <p v-if="!page.plans.length" class="msg">No passes are on sale right now.</p>
        <div v-if="deviceChoices > 1" class="devices" role="group" aria-label="How many devices">
          <span class="muted small">Devices</span>
          <button v-for="n in deviceChoices" :key="n" type="button" :class="['chip', { on: devices === n }]" :aria-pressed="devices === n" :disabled="busy" @click="devices = n">{{ n }}</button>
        </div>
        <ul class="plans">
          <li v-for="offer in page.plans" :key="offer.id">
            <button type="button" class="plan" :disabled="busy || page.sales_paused" @click="pick(offer)">
              <span class="plan-main">
                <span class="plan-time">{{ formatDuration(offer.duration_minutes) }}</span>
                <span v-if="showName(offer)" class="plan-name">{{ offer.name }}</span>
                <span v-if="offer.down_kbps" class="plan-facts">
                  <span>↓ {{ formatSpeed(offer.down_kbps) }}</span>
                  <span v-if="offer.up_kbps">↑ {{ formatSpeed(offer.up_kbps) }}</span>
                  <span>{{ devicesText }}</span>
                </span>
              </span>
              <span class="plan-buy"><span class="plan-price">{{ formatKes(priceOf(offer)) }}</span><span class="go">Buy</span></span>
            </button>
          </li>
        </ul>
      </section>

      <div class="tiles">
        <button type="button" class="tile" @click="openSheet('voucher')"><strong>Have a voucher?</strong><span>Use your code</span></button>
        <button v-if="page.care_phone" type="button" class="tile" @click="openSheet('help')"><strong>Need help?</strong><span>Talk to us</span></button>
      </div>
      <p v-if="(page.devices_per_pass ?? 1) > 1" class="muted small">One pass works on up to {{ page.devices_per_pass }} devices at the same time.</p>

      <PortalSheet v-if="sheet === 'pay' && choice" :title="order?.status === 'paid' ? 'You are paid up' : `Pay for ${formatDuration(choice.duration_minutes)}`" :vars="style" :busy="busy" @close="sheet = null">
        <div v-if="stk?.state === 'simulated_paid'" role="status" class="done">
          <h3>Test payment confirmed (sandbox)</h3>
          <p>No real internet access or financial entry was created.</p>
        </div>
        <div v-else-if="order?.status === 'paid'" role="status" class="done">
          <h3>Payment received</h3>
          <p>Your {{ formatDuration(order.duration_minutes) }} pass is recorded.</p>
          <p v-if="accessCode" class="code">Your code: <strong>{{ accessCode }}</strong><br />Use it as the user name and the password on the WiFi login page. Keep it private.</p>
          <button v-else type="button" class="primary" :disabled="codeBusy" @click="showCode">{{ codeBusy ? 'Please wait…' : 'Show my WiFi code' }}</button>
          <p v-if="codeError" class="error" role="alert">{{ codeError }}</p>
        </div>
        <form v-else class="form" @submit.prevent="buy">
          <p class="summary"><span>{{ choice.name }}</span><strong>{{ formatKes(order?.gross_minor ?? priceOf(choice)) }}</strong></p>
          <label for="phone">M-Pesa phone number</label>
          <input id="phone" v-model="phone" inputmode="tel" autocomplete="tel" placeholder="0712 345 678" :disabled="!!order || busy" required />
          <p v-if="order" class="muted small">To change your phone number, close this window and select a pass again. If you already approved payment, check its status first.</p>
          <p class="sandbox-note" role="note"><strong>Practice payment.</strong> This is a test: no real money moves and no internet access is given.</p>
          <button class="primary" type="submit" :disabled="busy || checking || !retryable || orderExpired || page.sales_paused">
            {{ busy ? 'Please wait…' : `Test pay ${formatKes(order?.gross_minor ?? priceOf(choice))}` }}
          </button>
          <p v-if="stk?.state === 'created' || stk?.state === 'sent'" class="muted" role="status">Waiting for your M-Pesa prompt or confirmation…</p>
          <p v-else-if="stk?.state === 'answered'" class="muted" role="status">Receipt received. Awaiting independent verification.</p>
          <p v-else-if="stk?.state === 'expired'" class="muted" role="status">Prompt timed out. A late payment can still be checked. Do not pay again if you already approved it.</p>
          <p v-else-if="stk?.state === 'failed'" class="muted" role="status">Prompt failed. You may try again.</p>
          <p v-if="orderExpired" class="muted">Order expired; late receipts can still be reconciled.</p>
          <button v-if="order && !polling" type="button" class="ghost" :disabled="busy || checking" @click="refreshOrder">Check again</button>
          <p v-if="error" class="error" role="alert">{{ error }}</p>
        </form>
      </PortalSheet>

      <PortalSheet v-if="sheet === 'voucher'" title="Use a voucher" :vars="style" :busy="busy" @close="sheet = null">
        <div v-if="redeemed" role="status" class="done">
          <h3>Voucher accepted</h3>
          <p>Your {{ formatDuration(redeemed.duration_minutes) }} pass is recorded. Keep this page open while we connect you.</p>
          <button type="button" class="primary" @click="sheet = null">Done</button>
        </div>
        <form v-else class="form" @submit.prevent="redeemVoucher">
          <label for="voucher-code">Voucher code</label>
          <input id="voucher-code" v-model="voucher" autocomplete="off" autocapitalize="characters" placeholder="XXXX-XXXX-XXXX" required />
          <label for="voucher-phone">Your phone number</label>
          <input id="voucher-phone" v-model="voucherPhone" inputmode="tel" autocomplete="tel" placeholder="0712 345 678" required />
          <button class="primary" type="submit" :disabled="busy">{{ busy ? 'Please wait…' : 'Use voucher' }}</button>
          <p v-if="error" class="error" role="alert">{{ error }}</p>
        </form>
      </PortalSheet>

      <PortalSheet v-if="sheet === 'help' && page.care_phone" title="Need help?" :vars="style" @close="sheet = null">
        <p>Call us and we will get you connected.</p>
        <a class="primary link" :href="`tel:${page.care_phone}`">Call {{ page.care_phone }}</a>
      </PortalSheet>
    </template>
  </main>
</template>

<style scoped>
.portal { min-height: 100vh; background: var(--bg); color: var(--text); padding: 0 16px 40px; max-width: 480px; margin: 0 auto; font-size: 16px; }
.hero { margin: 0 -16px 16px; padding: 28px 20px 24px; background: linear-gradient(160deg, var(--accent), color-mix(in srgb, var(--accent) 55%, #0f172a)); color: #fff; border-radius: 0 0 26px 26px; }
.eyebrow { margin: 0; font-size: 12px; letter-spacing: 0.14em; text-transform: uppercase; opacity: 0.85; }
.hero h1 { font-size: 28px; line-height: 1.15; margin: 6px 0 6px; }
.lead { margin: 0; opacity: 0.92; }
.muted { color: var(--muted); }
.sandbox-note { margin: 0; padding: 8px 10px; border: 1px dashed var(--line); border-radius: 8px; font-size: 13px; color: var(--muted); }
.small { font-size: 14px; }
.msg { text-align: center; margin: 40px 0; color: var(--muted); }
.advert { display: block; margin: 12px 0; }
.advert img { display: block; width: 100%; max-height: 200px; object-fit: cover; border-radius: 14px; border: 1px solid var(--line); }
.notice-box { background: var(--card); border: 1px solid var(--line); border-left: 4px solid var(--accent); border-radius: 12px; padding: 10px 12px; margin: 12px 0; }
.resume { width: 100%; margin: 4px 0 12px; padding: 12px; border-radius: 12px; border: 1px dashed var(--accent); background: color-mix(in srgb, var(--accent) 10%, var(--card)); color: var(--text); font: inherit; font-weight: 600; cursor: pointer; }
.plans { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 10px; }
.plan { width: 100%; display: flex; align-items: center; justify-content: space-between; gap: 12px; text-align: left; background: var(--card); color: var(--text); border: 1px solid var(--line); border-radius: 16px; padding: 14px 14px 14px 16px; font: inherit; cursor: pointer; box-shadow: 0 1px 2px rgba(15, 23, 42, 0.05); }
.plan:disabled { opacity: 0.55; cursor: not-allowed; }
.plan:active:not(:disabled) { transform: scale(0.99); }
.plan-main { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.plan-time { font-size: 18px; font-weight: 700; }
.plan-facts { display: flex; flex-wrap: wrap; gap: 4px 10px; color: var(--muted); font-size: 13px; }
.plan-name { color: var(--muted); font-size: 14px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.plan-buy { display: flex; align-items: center; gap: 10px; }
.plan-price { color: var(--accent); font-weight: 800; font-size: 18px; white-space: nowrap; }
.go { background: var(--accent); color: #fff; border-radius: 999px; padding: 8px 16px; font-weight: 700; font-size: 15px; }
.tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 10px; margin: 18px 0 8px; }
.tile { display: flex; flex-direction: column; gap: 2px; text-align: left; padding: 14px; border-radius: 14px; border: 1px solid var(--line); background: var(--card); color: var(--text); font: inherit; cursor: pointer; }
.tile span { color: var(--muted); font-size: 14px; }
.form { display: flex; flex-direction: column; gap: 10px; }
.form label { font-weight: 600; font-size: 14px; }
.form input { height: 50px; border: 1px solid var(--line); border-radius: 12px; padding: 0 14px; font-size: 18px; background: var(--bg); color: var(--text); }
.summary { display: flex; justify-content: space-between; align-items: center; margin: 0; padding: 12px 14px; border-radius: 12px; background: var(--bg); }
.primary { display: block; text-align: center; text-decoration: none; height: 52px; line-height: 52px; padding: 0; border: 0; border-radius: 14px; background: var(--accent); color: #fff; font-size: 18px; font-weight: 700; cursor: pointer; font-family: inherit; }
button.primary:disabled { opacity: 0.6; cursor: not-allowed; }
.ghost { height: 44px; border-radius: 12px; border: 1px solid var(--line); background: transparent; color: var(--text); font: inherit; cursor: pointer; }
.done h3 { margin: 0 0 4px; color: var(--accent); }
.done p { margin: 6px 0; }
.code { font-size: 1.05rem; word-break: break-all; }
.code strong { letter-spacing: 0.06em; }
.error { color: #dc2626; margin: 0; }
.devices { display: flex; align-items: center; gap: 8px; margin: 0 0 10px; }
.chip { min-width: 36px; height: 36px; border-radius: 18px; border: 1px solid var(--line); background: var(--card); color: var(--text); font: inherit; font-weight: 600; cursor: pointer; }
.chip.on { background: var(--accent); border-color: var(--accent); color: #fff; }
</style>
