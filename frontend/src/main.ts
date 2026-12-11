import { createApp } from 'vue'
import App from './App.vue'
import router from './router'
import './styles/tokens.css'

import { activateAudio, applyTheme } from './ui'
applyTheme()
window.addEventListener('pointerdown', activateAudio, { passive:true })
window.addEventListener('keydown', activateAudio)
createApp(App).use(router).mount('#app')
