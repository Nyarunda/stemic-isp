import { createApp } from 'vue'
import App from './App.vue'
import router from './router'
import './styles/tokens.css'

import { activateAudio, applyTheme, notify } from './ui'
applyTheme()
window.addEventListener('pointerdown', activateAudio, { passive:true })
window.addEventListener('keydown', activateAudio)

const app = createApp(App)
app.config.errorHandler = () => notify('error', 'failed')
app.use(router).mount('#app')
router.onError(() => notify('error', 'loadFailed'))
