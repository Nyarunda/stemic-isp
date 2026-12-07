// Keep a bearer invitation only in process memory while the recipient
// completes sign-in/MFA. Never persist it in local/session storage or query
// parameters. Reloading during sign-in requires reopening the email link.
import { ref } from 'vue'

export const invitationToken = ref('')
export function forgetInvitation() { invitationToken.value = '' }
