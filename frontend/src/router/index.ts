import { createRouter, createWebHashHistory } from 'vue-router';
import DashboardView from '@/views/DashboardView.vue';
import ProcessesView from '@/views/ProcessesView.vue';
import MemoryView from '@/views/MemoryView.vue';
import RulesView from '@/views/RulesView.vue';
import PerformanceView from '@/views/PerformanceView.vue';
import LogsView from '@/views/LogsView.vue';
import SettingsView from '@/views/SettingsView.vue';

export const router = createRouter({
  history: createWebHashHistory(),
  routes: [
    { path: '/', redirect: '/dashboard' },
    { path: '/dashboard', name: 'dashboard', component: DashboardView },
    { path: '/processes', name: 'processes', component: ProcessesView },
    { path: '/memory', name: 'memory', component: MemoryView },
    { path: '/rules', name: 'rules', component: RulesView },
    { path: '/performance', name: 'performance', component: PerformanceView },
    { path: '/logs', name: 'logs', component: LogsView },
    { path: '/settings', name: 'settings', component: SettingsView },
  ],
});
