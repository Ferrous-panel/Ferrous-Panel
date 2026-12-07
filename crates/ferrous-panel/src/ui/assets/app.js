// FerrousPanel Pure-Rust Native Frontend Core (Zero Node.js)
import { getLang, setLang, isEn, t, translateString, translateDomSubtree, installDomTranslator } from './i18n.js';
import { renderOverview, renderApps, renderFiles, renderDatabases } from './views-core.js';
import { renderWebserver, renderPhpSoftware, renderCpanel, renderMail, renderEdgePolyglot } from './views-infra.js';
import { renderSecurity, renderOptimizer, renderSsh, renderSettingsJobs, renderSysops } from './views-security.js';

export { getLang, isEn, t };

const TOKEN_KEY = 'fp_session_token';
const THEME_KEY = 'fp_theme';

export const state = window.__FP_STATE__ || (window.__FP_STATE__ = {
  boot: readBootConfig(),
  token: sessionStorage.getItem(TOKEN_KEY) || localStorage.getItem(TOKEN_KEY) || '',
  user: null,
  route: 'overview',
  renderedRoute: null,
  mobileNavOpen: false,
  activeJobPoll: null,
  telemetryHistory: [],
  refreshTimer: null,
  capabilities: null,
  renderSeq: 0,
  viewAbortController: null,
});

export function isActiveRender(seq, expectedRoute = null) {
  if (seq !== state.renderSeq) return false;
  if (expectedRoute && state.route !== expectedRoute) return false;
  return true;
}

export function clearRefreshTimer() {
  if (state.refreshTimer) {
    clearTimeout(state.refreshTimer);
    clearInterval(state.refreshTimer);
    state.refreshTimer = null;
  }
}

function readBootConfig() {
  try {
    const el = document.getElementById('ferrous-boot');
    if (el && el.textContent) return JSON.parse(el.textContent);
  } catch (_) {
    // ignore malformed boot block
  }
  return { version: '2.5.0', panelPort: 8443, securityEntrance: '/panel', customDomain: null, uiEngine: 'pure-rust-native' };
}

export function esc(val) {
  return String(val ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function fmtBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function fmtUptime(secs) {
  const s = Math.max(0, Math.floor(Number(secs) || 0));
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m ${s % 60}s`;
}

export function fmtTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  return d.toLocaleString(isEn() ? 'en-GB' : 'vi-VN', { hour12: false });
}

export function statusClass(status) {
  const s = String(status || '').toLowerCase();
  if (['running', 'active', 'online', 'completed', 'ok', 'healthy', 'installed', 'enabled', 'pass', 'ready', 'verified', 'connected', 'enforced'].includes(s)) return 'st-ok';
  if (['queued', 'pending', 'building', 'warning', 'warn', 'elevated', 'degraded', 'experimental', 'unverified', 'staged', 'standby', 'paused'].includes(s)) return 'st-warn';
  if (['failed', 'error', 'stopped', 'critical', 'under_attack', 'offline', 'missing', 'unavailable', 'not-installed', 'not_installed', 'engine_not_installed'].includes(s)) return 'st-err';
  return 'st-muted';
}

export function badgeClass(status) {
  const st = statusClass(status);
  if (st === 'st-ok') return 'badge badge-ok';
  if (st === 'st-warn') return 'badge badge-warn';
  if (st === 'st-err') return 'badge badge-err';
  return 'badge badge-muted';
}

export async function loadCapabilities(force = false) {
  if (state.capabilities && !force) return state.capabilities;
  try {
    state.capabilities = await api('GET', '/api/capabilities', undefined, { noCache: force });
  } catch (_) {
    state.capabilities = null;
  }
  return state.capabilities;
}

export const CAP_SOFTWARE_PKG_MAP = {
  edge_cloud_wasi: { pkgIds: ['pkg-wasmtime'], label: 'Cài Wasmtime (1-Click)' },
  edge_cloud_oci: { pkgIds: ['pkg-podman'], label: 'Cài Podman (1-Click)' },
  edge_cloud_wireguard: { pkgIds: ['pkg-wireguard'], label: 'Cài WireGuard (1-Click)' },
  mail_server: { pkgIds: ['pkg-postfix', 'pkg-dovecot', 'pkg-rspamd'], label: 'Cài Mail Stack (1-Click)' },
  fail2ban: { pkgIds: ['pkg-fail2ban'], label: 'Cài Fail2ban (1-Click)' },
  mariadb: { pkgIds: ['pkg-mariadb'], label: 'Cài MariaDB (1-Click)' },
  postgresql: { pkgIds: ['pkg-postgresql'], label: 'Cài PostgreSQL (1-Click)' },
  certbot: { pkgIds: ['pkg-certbot'], label: 'Cài Certbot (1-Click)' },
  ssl_certbot: { pkgIds: ['pkg-certbot'], label: 'Cài Certbot (1-Click)' },
  nginx: { pkgIds: ['pkg-nginx'], label: 'Cài Nginx (1-Click)' },
};

export async function installCapabilityPackages(capIds) {
  const list = Array.isArray(capIds) ? capIds : [capIds];
  const pkgSet = new Set();
  for (const cid of list) {
    const entry = CAP_SOFTWARE_PKG_MAP[cid];
    if (entry && Array.isArray(entry.pkgIds)) {
      entry.pkgIds.forEach((p) => pkgSet.add(p));
    }
  }
  const pkgs = Array.from(pkgSet);
  if (!pkgs.length) return;
  for (const pkgId of pkgs) {
    await api('POST', `/api/software/${encodeURIComponent(pkgId)}/action`, { action: 'install' });
  }
  await loadCapabilities(true);
  await renderCurrentView(true);
}

export function capOf(id) {
  const list = state.capabilities?.capabilities || state.capabilities?.features || [];
  return list.find((c) => c.id === id) || null;
}

export function isCapUnavailable(id) {
  const c = capOf(id);
  return Boolean(c && c.status === 'unavailable');
}

export function capBannerHtml(ids) {
  const list = (Array.isArray(ids) ? ids : [ids])
    .map((id) => capOf(id))
    .filter((c) => c && c.status !== 'ready');
  if (!list.length) return '';
  return list
    .map((c) => {
      const installMeta = (c.status === 'unavailable' || c.status === 'degraded') ? CAP_SOFTWARE_PKG_MAP[c.id] : null;
      return `
      <div class="cap-banner ${esc(c.status)}">
        <div class="cap-banner-head">
          <strong>${esc(c.label || c.name || c.id)}</strong>
          <div class="row" style="gap:8px">
            ${installMeta ? `<button type="button" class="btn btn-sm btn-primary" data-cap-install="${esc(c.id)}">${esc(installMeta.label)}</button>` : ''}
            <span class="${badgeClass(c.status)}">${esc(String(c.status || '').toUpperCase())}</span>
          </div>
        </div>
        <div>${esc(c.reason || 'Tính năng chưa sẵn sàng trên máy chủ này.')}</div>
        ${c.fixHint ? `<div class="cap-hint">Gợi ý khắc phục: ${esc(c.fixHint)}</div>` : ''}
      </div>
    `;
    })
    .join('');
}

export function capDisabledAttr(id) {
  const c = capOf(id);
  if (!c || c.status !== 'unavailable') return '';
  const title = `${c.reason || 'Không khả dụng'}${c.fixHint ? ` — ${c.fixHint}` : ''}`;
  return `disabled title="${esc(title)}"`;
}

export async function withBusy(btn, fn) {
  if (!btn) return fn();
  if (btn.disabled) return;
  btn.disabled = true;
  btn.dataset.busy = '1';
  try {
    return await fn();
  } finally {
    btn.dataset.busy = '';
    if (document.body.contains(btn)) {
      btn.disabled = false;
    }
  }
}

export async function waitForPanelReconnect(maxWaitMs = 12000, stepMs = 650) {
  const deadline = Date.now() + maxWaitMs;
  while (Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, stepMs));
    try {
      const resp = await fetch('/api/health', { cache: 'no-store', credentials: 'same-origin' });
      if (resp.ok) return true;
    } catch (_) {
      // still restarting
    }
  }
  return false;
}

function formatHttpError(status, contentType, text, data) {
  if (data && typeof data === 'object') {
    const raw = data.error || data.message;
    if (typeof raw === 'string' && raw.trim()) {
      const clean = raw.trim();
      return clean.length > 340 ? `${clean.slice(0, 340)}…` : clean;
    }
  }

  const ct = String(contentType || '').toLowerCase();
  const body = String(text || '').trim();
  const looksHtml =
    ct.includes('text/html') ||
    /^\s*(<!doctype\s+html|<html\b|<head\b|<body\b)/i.test(body);

  if (looksHtml) {
    const titleMatch = body.match(/<title[^>]*>([\s\S]*?)<\/title>/i);
    const title = titleMatch ? titleMatch[1].replace(/\s+/g, ' ').trim() : '';
    const rayMatch = body.match(/Ray ID:\s*<[^>]*>([a-zA-Z0-9-]+)</i) || body.match(/Ray ID:\s*([a-zA-Z0-9-]+)/i);
    const raySuffix = rayMatch ? ` (Ray ID: ${rayMatch[1]})` : '';
    if (status === 502) {
      return `Lỗi cổng kết nối HTTP 502 Bad Gateway${raySuffix}. Máy chủ hoặc dịch vụ backend chưa phản hồi — vui lòng kiểm tra trạng thái dịch vụ và thử lại.`;
    }
    if (status === 503) {
      return `Dịch vụ tạm thời gián đoạn (HTTP 503)${raySuffix}. Vui lòng thử lại sau ít giây.`;
    }
    if (status === 504 || status === 524) {
      return `Quá thời gian chờ phản hồi từ máy chủ (HTTP ${status})${raySuffix}. Tác vụ có thể đang chạy chậm hoặc bị ngắt bởi proxy.`;
    }
    if (title) {
      return `HTTP ${status}: ${title}${raySuffix}`;
    }
    return `Máy chủ hoặc proxy trả về trang lỗi HTML (HTTP ${status})${raySuffix}.`;
  }

  if (body) {
    const singleLine = body.replace(/\s+/g, ' ').trim();
    return singleLine.length > 300 ? `${singleLine.slice(0, 300)}…` : singleLine;
  }
  return `Yêu cầu thất bại (HTTP ${status})`;
}

export function toast(message, kind = 'ok') {
  const root = document.getElementById('toast-root');
  if (!root) return;
  while (root.children.length >= 4) {
    root.firstElementChild?.remove();
  }
  const raw = translateString(String(message ?? '').trim());
  const display = raw.length > 340 ? `${raw.slice(0, 340)}…` : raw;
  const variant = kind === 'err' ? 'err' : (kind === 'warn' ? 'warn' : 'ok');
  const el = document.createElement('div');
  el.className = `toast ${variant}`;
  el.setAttribute('role', variant === 'err' ? 'alert' : 'status');
  el.innerHTML = `<div class="toast-msg">${esc(display)}</div><button type="button" class="toast-close" aria-label="${esc(t('Đóng thông báo', 'Dismiss'))}">×</button>`;
  const ttlMs = variant === 'err' ? 7800 : (variant === 'warn' ? 6200 : 4600);
  let timerId = null;
  const removeToast = () => {
    if (timerId) clearTimeout(timerId);
    el.remove();
  };
  const armTimer = (ms) => {
    if (timerId) clearTimeout(timerId);
    timerId = setTimeout(removeToast, ms);
  };
  el.querySelector('.toast-close')?.addEventListener('click', removeToast);
  el.addEventListener('mouseenter', () => {
    if (timerId) clearTimeout(timerId);
  });
  el.addEventListener('mouseleave', () => armTimer(2400));
  root.appendChild(el);
  armTimer(ttlMs);
}

let activeModalCleanup = null;
let activeModalBeforeClose = null;
let activePopoverCleanup = null;

export function closeActionMenu() {
  if (typeof activePopoverCleanup === 'function') {
    const fn = activePopoverCleanup;
    activePopoverCleanup = null;
    try { fn(); } catch (_) {}
  }
  const root = document.getElementById('popover-root');
  if (root) root.innerHTML = '';
}

export function openActionMenu(anchorBtn, items = []) {
  closeActionMenu();
  const root = document.getElementById('popover-root');
  if (!root || !anchorBtn) return;

  const validItems = (Array.isArray(items) ? items : []).filter(Boolean);
  if (!validItems.length) return;

  const menuEl = document.createElement('div');
  menuEl.className = 'action-menu-popover';
  menuEl.setAttribute('role', 'menu');
  menuEl.innerHTML = validItems
    .map((it, idx) => {
      if (it.sep) return '<div class="action-menu-sep" role="separator"></div>';
      return `<button type="button" class="action-menu-item ${it.danger ? 'danger' : ''}" role="menuitem" data-menu-idx="${idx}" ${it.disabled ? 'disabled' : ''}>
        <span>${esc(translateString(it.label || ''))}</span>
        ${it.hint ? `<span class="meta-line mono" style="font-size:11px">${esc(it.hint)}</span>` : ''}
      </button>`;
    })
    .join('');

  root.appendChild(menuEl);
  if (isEn()) translateDomSubtree(menuEl);

  const anchorRect = anchorBtn.getBoundingClientRect();
  const menuRect = menuEl.getBoundingClientRect();
  const pad = 10;
  let left = anchorRect.right - menuRect.width;
  if (left < pad) left = pad;
  if (left + menuRect.width > window.innerWidth - pad) {
    left = Math.max(pad, window.innerWidth - menuRect.width - pad);
  }
  let top = anchorRect.bottom + 6;
  if (top + menuRect.height > window.innerHeight - pad && anchorRect.top - menuRect.height - 6 >= pad) {
    top = anchorRect.top - menuRect.height - 6;
  }
  menuEl.style.left = `${Math.round(left)}px`;
  menuEl.style.top = `${Math.round(top)}px`;

  menuEl.querySelectorAll('[data-menu-idx]').forEach((btnEl) => {
    btnEl.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const item = validItems[Number(btnEl.dataset.menuIdx)];
      closeActionMenu();
      if (item && typeof item.onClick === 'function') {
        item.onClick();
      }
    });
  });

  const onOutsidePointer = (ev) => {
    if (!menuEl.contains(ev.target) && !anchorBtn.contains(ev.target)) {
      closeActionMenu();
    }
  };
  const onDismissViewport = () => closeActionMenu();

  setTimeout(() => {
    document.addEventListener('pointerdown', onOutsidePointer, true);
    window.addEventListener('resize', onDismissViewport);
    window.addEventListener('scroll', onDismissViewport, true);
  }, 0);

  activePopoverCleanup = () => {
    document.removeEventListener('pointerdown', onOutsidePointer, true);
    window.removeEventListener('resize', onDismissViewport);
    window.removeEventListener('scroll', onDismissViewport, true);
  };
}

export function closeConfirm() {
  const root = document.getElementById('confirm-root');
  if (root) root.innerHTML = '';
}

export function closeModal({ force = false } = {}) {
  const root = document.getElementById('modal-root');
  if (!root || !root.innerHTML) return true;
  if (!force) {
    const bodyEl = document.getElementById('fp-modal-body');
    const isDirty =
      bodyEl?.dataset?.dirty === '1' ||
      (typeof activeModalBeforeClose === 'function' && activeModalBeforeClose() === false);
    if (isDirty) {
      confirmAction(
        t('Hủy thay đổi chưa lưu?', 'Discard unsaved changes?'),
        t(
          'Bạn có nội dung chỉnh sửa chưa lưu. Đóng hộp thoại và hủy các thay đổi này?',
          'You have unsaved changes in this editor. Close dialog and discard them?',
        ),
        () => {
          closeModal({ force: true });
        },
        true,
      );
      return false;
    }
  }
  closeActionMenu();
  if (typeof activeModalCleanup === 'function') {
    const fn = activeModalCleanup;
    activeModalCleanup = null;
    try { fn(); } catch (_) {}
  }
  activeModalBeforeClose = null;
  root.innerHTML = '';
  return true;
}

export function openModal(title, bodyHtml, { large = false, small = false, onMount, onClose, beforeClose } = {}) {
  const root = document.getElementById('modal-root');
  if (!root) return;
  closeActionMenu();
  if (typeof activeModalCleanup === 'function') {
    const prevCleanup = activeModalCleanup;
    activeModalCleanup = null;
    try { prevCleanup(); } catch (_) {}
  }
  activeModalCleanup = typeof onClose === 'function' ? onClose : null;
  activeModalBeforeClose = typeof beforeClose === 'function' ? beforeClose : null;

  const sizeCls = large ? 'modal-lg' : (small ? 'modal-sm' : '');
  root.innerHTML = `
    <div class="backdrop" id="fp-modal-backdrop">
      <div class="modal ${sizeCls}" role="dialog" aria-modal="true">
        <div class="modal-head">
          <h3 class="modal-title">${esc(translateString(title))}</h3>
          <button type="button" class="btn btn-sm" id="fp-modal-close">${esc(t('Đóng', 'Close'))}</button>
        </div>
        <div id="fp-modal-body">${bodyHtml}</div>
      </div>
    </div>
  `;
  if (isEn()) translateDomSubtree(root);
  const backdrop = document.getElementById('fp-modal-backdrop');
  const closeBtn = document.getElementById('fp-modal-close');
  closeBtn?.addEventListener('click', () => closeModal());
  backdrop?.addEventListener('click', (e) => {
    if (e.target === backdrop) closeModal();
  });
  if (typeof onMount === 'function') onMount(document.getElementById('fp-modal-body'));
}

export function confirmAction(title, message, onConfirm, danger = true) {
  const root = document.getElementById('confirm-root') || document.getElementById('modal-root');
  if (!root) return;
  closeActionMenu();
  root.innerHTML = `
    <div class="confirm-backdrop" id="fp-confirm-backdrop">
      <div class="modal modal-sm" role="alertdialog" aria-modal="true">
        <div class="modal-head">
          <h3 class="modal-title">${esc(translateString(title))}</h3>
          <button type="button" class="btn btn-sm" id="fp-confirm-x">${esc(t('Đóng', 'Close'))}</button>
        </div>
        <div id="fp-confirm-body">
          <p class="page-desc" style="margin-bottom:18px;color:var(--text-secondary)">${esc(translateString(message))}</p>
          <div class="row" style="justify-content:flex-end;gap:8px">
            <button type="button" class="btn" id="fp-confirm-cancel">${esc(t('Hủy', 'Cancel'))}</button>
            <button type="button" class="btn ${danger ? 'btn-danger' : 'btn-primary'}" id="fp-confirm-ok">${esc(t('Xác nhận', 'Confirm'))}</button>
          </div>
        </div>
      </div>
    </div>
  `;
  if (isEn()) translateDomSubtree(root);
  const backdrop = root.querySelector('#fp-confirm-backdrop');
  const cancelBtn = root.querySelector('#fp-confirm-cancel');
  const xBtn = root.querySelector('#fp-confirm-x');
  const okBtn = root.querySelector('#fp-confirm-ok');
  let busy = false;
  const safeDismiss = () => {
    if (!busy) closeConfirm();
  };
  cancelBtn?.addEventListener('click', safeDismiss);
  xBtn?.addEventListener('click', safeDismiss);
  backdrop?.addEventListener('click', (e) => {
    if (e.target === backdrop) safeDismiss();
  });
  okBtn?.addEventListener('click', () =>
    withBusy(okBtn, async () => {
      busy = true;
      if (cancelBtn) cancelBtn.disabled = true;
      if (xBtn) xBtn.disabled = true;
      try {
        await onConfirm();
      } finally {
        busy = false;
        closeConfirm();
      }
    }),
  );
  setTimeout(() => okBtn?.focus(), 20);
}

export function closeJobDrawer() {
  state.activeJobPoll = null;
  const root = document.getElementById('drawer-root');
  if (root) root.innerHTML = '';
}

export async function openJobDrawer(jobId) {
  const root = document.getElementById('drawer-root');
  if (!root) return;
  const pollToken = Symbol('job-poll');
  state.activeJobPoll = pollToken;

  root.innerHTML = `
    <div class="drawer-backdrop" id="fp-drawer-backdrop">
      <div class="drawer" role="dialog" aria-modal="true">
        <div class="row-between">
          <div>
            <h3 class="modal-title" id="job-drawer-title">${esc(t('Tác vụ nền', 'Background Job'))}</h3>
            <div class="meta-line mono" id="job-drawer-meta">${esc(jobId)}</div>
          </div>
          <button type="button" class="btn btn-sm" id="job-drawer-close">${esc(t('Đóng', 'Close'))}</button>
        </div>
        <div class="bar-track"><div class="bar-fill" id="job-drawer-bar" style="width:10%"></div></div>
        <pre class="terminal-box" id="job-drawer-log" style="flex:1;max-height:none">${esc(t('Đang kết nối luồng log thời gian thực…', 'Connecting to real-time log stream…'))}</pre>
      </div>
    </div>
  `;
  if (isEn()) translateDomSubtree(root);
  document.getElementById('job-drawer-close')?.addEventListener('click', closeJobDrawer);
  document.getElementById('fp-drawer-backdrop')?.addEventListener('click', (e) => {
    if (e.target.id === 'fp-drawer-backdrop') closeJobDrawer();
  });

  let offset = 0;
  const logEl = document.getElementById('job-drawer-log');
  if (logEl) logEl.textContent = '';

  while (state.activeJobPoll === pollToken) {
    try {
      const res = await api('GET', `/api/jobs/${encodeURIComponent(jobId)}/poll?offset=${offset}&waitMs=8000`);
      if (state.activeJobPoll !== pollToken) break;
      const job = res.job || {};
      const titleEl = document.getElementById('job-drawer-title');
      const metaEl = document.getElementById('job-drawer-meta');
      const barEl = document.getElementById('job-drawer-bar');
      if (titleEl) titleEl.textContent = job.title || jobId;
      if (metaEl) metaEl.textContent = `${job.id || jobId} · ${job.status || 'running'} · ${job.progress ?? 0}%`;
      if (barEl) {
        barEl.style.width = `${Math.min(100, Math.max(5, Number(job.progress) || 0))}%`;
        barEl.className = `bar-fill ${job.status === 'failed' ? 'err' : job.status === 'completed' ? 'ok' : ''}`;
      }
      if (res.logChunk && logEl) {
        logEl.textContent += res.logChunk;
        logEl.scrollTop = logEl.scrollHeight;
      }
      offset = Number(res.nextOffset ?? offset);
      if (res.done) {
        if (job.error && logEl) {
          logEl.textContent += `\n[LỖI] ${job.error}\n`;
        }
        toast(job.status === 'completed' ? `Hoàn tất: ${job.title}` : `Thất bại: ${job.title}`, job.status === 'completed' ? 'ok' : 'err');
        break;
      }
    } catch (err) {
      if (logEl) logEl.textContent += `\n[Kết nối poll lỗi]: ${err.message}\n`;
      break;
    }
  }
}

const getApiCache = window.__FP_API_CACHE__ || (window.__FP_API_CACHE__ = new Map());
const inflightGetMap = window.__FP_INFLIGHT_MAP__ || (window.__FP_INFLIGHT_MAP__ = new Map());
const visitedRoutes = window.__FP_VISITED_ROUTES__ || (window.__FP_VISITED_ROUTES__ = new Set());
const GET_CACHE_TTL_MS = 15000;

export function invalidateApiCache() {
  getApiCache.clear();
}

function isCacheableGetPath(path, responseType, noCache) {
  if (noCache || responseType !== 'json') return false;
  if (
    path.includes('/poll') ||
    path.includes('/logs') ||
    path.includes('download=1') ||
    path.includes('refresh=1') ||
    path.startsWith('/api/auth/') ||
    path.startsWith('/api/files') ||
    path.startsWith('/api/telemetry') ||
    path.startsWith('/api/sysops')
  ) {
    return false;
  }
  return true;
}

function cloneCachedValue(val) {
  if (val === null || typeof val !== 'object') return val;
  if (typeof structuredClone === 'function') {
    try { return structuredClone(val); } catch (_) {}
  }
  return JSON.parse(JSON.stringify(val));
}

export async function api(
  method,
  path,
  body = undefined,
  {
    rawBody = false,
    contentType = 'application/json',
    responseType = 'json',
    timeoutMs = 35000,
    signal = null,
    keepAlive = false,
    retries = undefined,
    noCache = false,
  } = {},
) {
  const upperMethod = String(method || 'GET').toUpperCase();
  const canCache = upperMethod === 'GET' && isCacheableGetPath(path, responseType, noCache);

  if (canCache) {
    const hit = getApiCache.get(path);
    if (hit && Date.now() - hit.ts < GET_CACHE_TTL_MS) {
      return cloneCachedValue(hit.data);
    }
    if (!signal && inflightGetMap.has(path)) {
      try {
        const shared = await inflightGetMap.get(path);
        return cloneCachedValue(shared);
      } catch (_) {
        inflightGetMap.delete(path);
      }
    }
  }

  const runFetch = async () => {
    const maxRetries = typeof retries === 'number'
      ? retries
      : (upperMethod === 'GET' && !path.includes('/poll') ? 1 : 0);

    let attempt = 0;
    while (true) {
      const headers = {
        'Accept': responseType === 'blob' ? '*/*' : 'application/json',
        'X-Requested-With': 'FerrousPanel-UI',
      };
      if (state.token) {
        headers['Authorization'] = `Bearer ${state.token}`;
        headers['X-FP-Session'] = state.token;
      }

      const reqCtrl = new AbortController();
      let timedOut = false;
      const viewSignal = null;

      const onExternalAbort = () => reqCtrl.abort('cancelled');
      if (signal) {
        if (signal.aborted) {
          const abortErr = new Error('Yêu cầu đã được hủy do chuyển trang.');
          abortErr.isAbort = true;
          throw abortErr;
        }
        signal.addEventListener('abort', onExternalAbort, { once: true });
      }
      if (viewSignal) {
        if (viewSignal.aborted) {
          const abortErr = new Error('Yêu cầu đã được hủy do chuyển trang.');
          abortErr.isAbort = true;
          throw abortErr;
        }
        viewSignal.addEventListener('abort', onExternalAbort, { once: true });
      }

      const effectiveTimeout = Number(timeoutMs) > 0 ? Number(timeoutMs) : 35000;
      const timeoutHandle = setTimeout(() => {
        timedOut = true;
        reqCtrl.abort('timeout');
      }, effectiveTimeout);

      const init = {
        method: upperMethod,
        credentials: 'same-origin',
        cache: 'no-store',
        headers,
        signal: reqCtrl.signal,
      };
      if (body !== undefined) {
        if (rawBody) {
          headers['Content-Type'] = contentType;
          init.body = body;
        } else {
          headers['Content-Type'] = 'application/json';
          init.body = JSON.stringify(body);
        }
      }

      let resp;
      try {
        resp = await fetch(path, init);
      } catch (fetchErr) {
        clearTimeout(timeoutHandle);
        if (signal) signal.removeEventListener('abort', onExternalAbort);
        if (viewSignal) viewSignal.removeEventListener('abort', onExternalAbort);

        if (timedOut) {
          const err = new Error(`Quá thời gian chờ phản hồi từ máy chủ (${Math.round(effectiveTimeout / 1000)}s).`);
          err.isTimeout = true;
          throw err;
        }
        if (reqCtrl.signal.aborted || fetchErr?.name === 'AbortError') {
          const abortErr = new Error('Yêu cầu đã được hủy do chuyển trang.');
          abortErr.isAbort = true;
          throw abortErr;
        }
        if (attempt < maxRetries) {
          attempt += 1;
          await new Promise((r) => setTimeout(r, 350 * attempt));
          continue;
        }
        throw new Error(`Lỗi kết nối mạng tới máy chủ: ${fetchErr?.message || 'NetworkError'}`);
      } finally {
        clearTimeout(timeoutHandle);
        if (signal) signal.removeEventListener('abort', onExternalAbort);
        if (viewSignal) viewSignal.removeEventListener('abort', onExternalAbort);
      }

      if (resp.status === 401 && path !== '/api/auth/login') {
        clearRefreshTimer();
        getApiCache.clear();
        visitedRoutes.clear();
        state.renderSeq += 1;
        if (state.viewAbortController) {
          state.viewAbortController.abort('unauthorized');
          state.viewAbortController = null;
        }
        state.user = null;
        state.token = '';
        sessionStorage.removeItem(TOKEN_KEY);
        localStorage.removeItem(TOKEN_KEY);
        renderLogin('Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại.');
        throw new Error('Unauthorized');
      }

      if (attempt < maxRetries && [502, 503, 504].includes(resp.status)) {
        attempt += 1;
        await new Promise((r) => setTimeout(r, 450 * attempt));
        continue;
      }

      const respContentType = resp.headers.get('content-type') || '';

      if (responseType === 'blob') {
        if (!resp.ok) {
          const txt = await resp.text();
          const err = new Error(formatHttpError(resp.status, respContentType, txt, null));
          err.status = resp.status;
          throw err;
        }
        return resp.blob();
      }

      const text = await resp.text();
      let data = null;
      try {
        data = text ? JSON.parse(text) : null;
      } catch (_) {
        data = text;
      }
      if (!resp.ok) {
        const msg = formatHttpError(resp.status, respContentType, text, data);
        const err = new Error(msg);
        err.status = resp.status;
        throw err;
      }
      if (upperMethod !== 'GET') {
        getApiCache.clear();
      } else if (canCache) {
        if (getApiCache.size > 120) getApiCache.clear();
        getApiCache.set(path, { ts: Date.now(), data: cloneCachedValue(data) });
      }
      return data;
    }
  };

  if (canCache && !signal) {
    const p = runFetch().finally(() => {
      inflightGetMap.delete(path);
    });
    inflightGetMap.set(path, p);
    const out = await p;
    return cloneCachedValue(out);
  }
  return runFetch();
}

function applyTheme(theme) {
  const isDark = theme !== 'light';
  document.documentElement.classList.toggle('dark', isDark);
  localStorage.setItem(THEME_KEY, isDark ? 'dark' : 'light');
}

const ICON_SUN = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/></svg>';
const ICON_MOON = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/></svg>';
const ICON_SEARCH = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/></svg>';
const ICON_REFRESH = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12a9 9 0 1 1-2.64-6.36L21 8"/><path d="M21 3v5h-5"/></svg>';

const NAV_ICONS = {
  overview: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="3" width="7" height="9" rx="1.5"/><rect x="14" y="3" width="7" height="5" rx="1.5"/><rect x="14" y="12" width="7" height="9" rx="1.5"/><rect x="3" y="16" width="7" height="5" rx="1.5"/></svg>',
  apps: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M3.6 9h16.8M3.6 15h16.8"/><path d="M12 3a14.5 14.5 0 0 0 0 18 14.5 14.5 0 0 0 0-18z"/></svg>',
  files: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>',
  databases: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><ellipse cx="12" cy="5" rx="8" ry="3"/><path d="M4 5v14c0 1.66 3.58 3 8 3s8-1.34 8-3V5"/><path d="M4 12c0 1.66 3.58 3 8 3s8-1.34 8-3"/></svg>',
  webserver: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="6" rx="1.5"/><rect x="3" y="14" width="18" height="6" rx="1.5"/><path d="M7 7h.01M7 17h.01"/></svg>',
  software: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m16.5 9.4-9-5.19M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z"/><path d="M3.27 6.96 12 12.01l8.73-5.05M12 22.08V12"/></svg>',
  cpanel: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg>',
  mail: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="5" width="18" height="14" rx="2"/><path d="m3 7 9 6 9-6"/></svg>',
  edge: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polygon points="12 2 2 7 12 12 22 7 12 2"/><polyline points="2 17 12 22 22 17"/><polyline points="2 12 12 17 22 12"/></svg>',
  sysops: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="22 12 18 12 15 21 9 3 6 12 2 12"/></svg>',
  security: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/><path d="m9 12 2 2 4-4"/></svg>',
  optimizer: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M13 2 3 14h9l-1 8 10-12h-9l1-8z"/></svg>',
  ssh: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>',
  settings: '<svg class="nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>',
};

function toggleTheme() {
  const next = document.documentElement.classList.contains('dark') ? 'light' : 'dark';
  applyTheme(next);
  const label = next === 'dark' ? t('Giao diện sáng', 'Light Theme') : t('Giao diện tối', 'Dark Theme');
  const btn = document.getElementById('theme-toggle-btn');
  if (btn) {
    btn.innerHTML = next === 'dark' ? ICON_SUN : ICON_MOON;
    btn.setAttribute('title', label);
    btn.setAttribute('aria-label', label);
  }
  const mobBtn = document.getElementById('sidebar-theme-btn');
  if (mobBtn) mobBtn.textContent = label;
}

export function toggleLanguage() {
  const next = getLang() === 'en' ? 'vi' : 'en';
  setLang(next);
  closeActionMenu();
  if (state.user) {
    renderShell();
    if (next === 'en') {
      ['modal-root', 'drawer-root', 'confirm-root'].forEach((rid) => {
        const el = document.getElementById(rid);
        if (el && el.innerHTML) translateDomSubtree(el);
      });
    }
  } else {
    renderLogin();
  }
}

const NAV_GROUPS = [
  {
    label: 'Điều hành cốt lõi',
    items: [
      { id: 'overview', label: 'Tổng quan hệ thống' },
      { id: 'apps', label: 'Website & Ứng dụng' },
      { id: 'files', label: 'Quản lý Tệp' },
      { id: 'databases', label: 'FPSql & Database' },
    ],
  },
  {
    label: 'Hạ tầng & Dịch vụ',
    items: [
      { id: 'webserver', label: 'Web Engine (Nginx/FX)' },
      { id: 'software', label: 'PHP-FPM & Phần mềm' },
      { id: 'cpanel', label: 'Cron, Backup & DNS' },
      { id: 'mail', label: 'Máy chủ Mail' },
      { id: 'edge', label: 'Edge Cloud & Polyglot' },
    ],
  },
  {
    label: 'Bảo mật & Hệ thống',
    items: [
      { id: 'sysops', label: 'Tiến trình & Hệ thống' },
      { id: 'security', label: 'Bảo mật & Audit Log' },
      { id: 'optimizer', label: 'Tối ưu & Chẩn đoán' },
      { id: 'ssh', label: 'SSH & Terminal' },
      { id: 'settings', label: 'Tác vụ nền & Cài đặt' },
    ],
  },
];

const ROUTE_TITLES = Object.fromEntries(
  NAV_GROUPS.flatMap((g) => g.items.map((it) => [it.id, it.label])),
);

export function navigate(routeId) {
  if (!ROUTE_TITLES[routeId]) routeId = 'overview';
  closeActionMenu();
  state.route = routeId;
  state.mobileNavOpen = false;
  if (window.location.hash !== `#${routeId}`) {
    window.history.replaceState(null, '', `#${routeId}`);
  }
  updateShellChrome();
  try {
    window.scrollTo({ top: 0, left: 0, behavior: 'instant' });
  } catch (_) {
    window.scrollTo(0, 0);
  }
  if (document.documentElement) document.documentElement.scrollTop = 0;
  if (document.body) document.body.scrollTop = 0;
  renderCurrentView();
}

function updateShellChrome() {
  document.querySelectorAll('.nav-btn[data-route]').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.route === state.route);
  });
  const bc = document.getElementById('topbar-breadcrumb-curr');
  if (bc) bc.textContent = translateString(ROUTE_TITLES[state.route] || 'Tổng quan hệ thống');
  const sidebar = document.getElementById('fp-sidebar');
  if (sidebar) sidebar.classList.toggle('open', state.mobileNavOpen);
  const backdrop = document.getElementById('fp-sidebar-backdrop');
  if (backdrop) backdrop.classList.toggle('open', state.mobileNavOpen);
  document.body.classList.toggle('nav-open', state.mobileNavOpen);
}

function renderSkeleton(container) {
  container.innerHTML = `
    <div style="display:flex;flex-direction:column;gap:16px" aria-busy="true" aria-label="${esc(t('Đang tải dữ liệu', 'Loading data'))}">
      <div style="display:flex;flex-direction:column;gap:8px">
        <div class="skel skel-title"></div>
        <div class="skel skel-sub"></div>
      </div>
      <div class="kpi-grid">
        <div class="skel skel-kpi"></div>
        <div class="skel skel-kpi"></div>
        <div class="skel skel-kpi"></div>
        <div class="skel skel-kpi"></div>
      </div>
      <div class="skel skel-table"></div>
    </div>
  `;
}

export function openQuickJump() {
  const allItems = NAV_GROUPS.flatMap((g) =>
    g.items.map((it) => ({
      ...it,
      group: g.label,
      displayLabel: translateString(it.label),
      displayGroup: translateString(g.label),
    })),
  );
  openModal('Chuyển nhanh phân hệ (Ctrl+K)', `
    <input class="input" id="cmdk-input" placeholder="${esc(t('Gõ tên phân hệ (Website, FPSql, PHP, Mail, Security, Edge…)', 'Type module name (Websites, FPSql, PHP, Mail, Security, Edge…)'))}" autocomplete="off" />
    <div class="cmdk-list" id="cmdk-list"></div>
  `, {
    onMount(body) {
      const input = body.querySelector('#cmdk-input');
      const listEl = body.querySelector('#cmdk-list');
      let selectedIdx = 0;
      let filtered = allItems;

      function drawList() {
        const q = (input?.value || '').trim().toLowerCase();
        filtered = q
          ? allItems.filter(
              (it) =>
                it.label.toLowerCase().includes(q) ||
                it.displayLabel.toLowerCase().includes(q) ||
                it.id.includes(q) ||
                it.group.toLowerCase().includes(q) ||
                it.displayGroup.toLowerCase().includes(q),
            )
          : allItems;
        if (selectedIdx >= filtered.length) selectedIdx = 0;
        listEl.innerHTML = filtered.length
          ? filtered.map((it, idx) => `
              <button type="button" class="cmdk-item ${idx === selectedIdx ? 'active' : ''}" data-cmdk-route="${esc(it.id)}">
                <span class="row" style="gap:9px">${NAV_ICONS[it.id] || ''}<strong>${esc(it.displayLabel)}</strong></span>
                <span class="cmdk-group">${esc(it.displayGroup)}</span>
              </button>`).join('')
          : `<div class="empty-state" style="padding:16px">${esc(t('Không tìm thấy phân hệ phù hợp.', 'No matching module found.'))}</div>`;
        listEl.querySelectorAll('[data-cmdk-route]').forEach((b) => {
          b.addEventListener('click', () => {
            closeModal({ force: true });
            navigate(b.dataset.cmdkRoute);
          });
        });
      }

      input?.addEventListener('input', () => { selectedIdx = 0; drawList(); });
      input?.addEventListener('keydown', (e) => {
        if (e.key === 'ArrowDown') {
          e.preventDefault();
          if (filtered.length) { selectedIdx = (selectedIdx + 1) % filtered.length; drawList(); }
        } else if (e.key === 'ArrowUp') {
          e.preventDefault();
          if (filtered.length) { selectedIdx = (selectedIdx - 1 + filtered.length) % filtered.length; drawList(); }
        } else if (e.key === 'Enter' && filtered[selectedIdx]) {
          e.preventDefault();
          closeModal({ force: true });
          navigate(filtered[selectedIdx].id);
        }
      });
      drawList();
      setTimeout(() => input?.focus(), 20);
    },
  });
}

export async function renderCurrentView(forceRefresh = false) {
  clearRefreshTimer();
  closeActionMenu();
  if (forceRefresh) {
    invalidateApiCache();
  }
  if (state.viewAbortController) {
    state.viewAbortController.abort('route-change');
  }
  state.viewAbortController = new AbortController();
  const seq = ++state.renderSeq;
  const routeAtStart = state.route;

  const container = document.getElementById('view-container');
  const progressEl = document.getElementById('topbar-progress');
  if (!container) return;

  if (progressEl) progressEl.classList.add('active');
  const switchingRoute = state.renderedRoute && state.renderedRoute !== routeAtStart;
  if (!visitedRoutes.has(routeAtStart) || !container.children.length) {
    renderSkeleton(container);
    container.classList.remove('view-loading');
  } else if (switchingRoute) {
    container.classList.add('view-loading');
  }

  try {
    await loadCapabilities(forceRefresh);
    if (!isActiveRender(seq, routeAtStart)) return;

    switch (routeAtStart) {
      case 'overview':
        await renderOverview(container, seq);
        break;
      case 'apps':
        await renderApps(container, seq);
        break;
      case 'files':
        await renderFiles(container, seq);
        break;
      case 'databases':
        await renderDatabases(container, seq);
        break;
      case 'webserver':
        await renderWebserver(container, seq);
        break;
      case 'software':
        await renderPhpSoftware(container, seq);
        break;
      case 'cpanel':
        await renderCpanel(container, seq);
        break;
      case 'mail':
        await renderMail(container, seq);
        break;
      case 'edge':
        await renderEdgePolyglot(container, seq);
        break;
      case 'sysops':
        await renderSysops(container, seq);
        break;
      case 'security':
        await renderSecurity(container, seq);
        break;
      case 'optimizer':
        await renderOptimizer(container, seq);
        break;
      case 'ssh':
        await renderSsh(container, seq);
        break;
      case 'settings':
        await renderSettingsJobs(container, seq);
        break;
      default:
        await renderOverview(container, seq);
    }
    if (isActiveRender(seq, routeAtStart)) {
      visitedRoutes.add(routeAtStart);
      state.renderedRoute = routeAtStart;
    }
  } catch (err) {
    if (!isActiveRender(seq, routeAtStart)) return;
    if (err?.isAbort) return;
    if (err.message !== 'Unauthorized') {
      container.innerHTML = `
        <div class="surface">
          <div class="alert-err">${esc(t('Không thể tải phân hệ:', 'Failed to load module:'))} ${esc(err.message)}</div>
          <button type="button" class="btn" id="retry-view-btn">${esc(t('Thử tải lại', 'Retry'))}</button>
        </div>
      `;
      document.getElementById('retry-view-btn')?.addEventListener('click', () => renderCurrentView(true));
    }
  } finally {
    if (isActiveRender(seq, routeAtStart)) {
      container.classList.remove('view-loading');
      if (progressEl) progressEl.classList.remove('active');
    }
  }
}

export async function handleLogout() {
  clearRefreshTimer();
  closeActionMenu();
  closeConfirm();
  closeModal({ force: true });
  closeJobDrawer();
  state.renderSeq += 1;
  state.renderedRoute = null;
  if (state.viewAbortController) {
    state.viewAbortController.abort('logout');
    state.viewAbortController = null;
  }
  try {
    await api('POST', '/api/auth/logout', { token: state.token || null }, { keepAlive: true, timeoutMs: 8000 });
  } catch (_) {
    // clear local session regardless
  }
  state.token = '';
  state.user = null;
  state.capabilities = null;
  sessionStorage.removeItem(TOKEN_KEY);
  localStorage.removeItem(TOKEN_KEY);
  toast('Đã đăng xuất khỏi FerrousPanel.');
  renderLogin();
}

function brandMarkSvg(gradId) {
  return `<svg viewBox="0 0 64 64" fill="none" xmlns="http://www.w3.org/2000/svg"><defs><linearGradient id="${gradId}" x1="10" y1="6" x2="54" y2="58" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#FB923C"/><stop offset="100%" stop-color="#EA580C"/></linearGradient></defs><polygon points="32,3 57,17.5 57,46.5 32,61 7,46.5 7,17.5" fill="url(#${gradId})"/><polygon points="32,8 52,19.5 52,44.5 32,56 12,44.5 12,19.5" fill="#0F172A"/><path d="M22 18 H44 L41 24 H28.5 V29.5 H39.5 V35 H28.5 V47 H22 Z" fill="#F8FAFC"/><path d="M34.5 37 H43.5 V43.5 L40 47 H34.5 Z" fill="#F97316"/></svg>`;
}

function renderShell() {
  const root = document.getElementById('app');
  if (!root) return;
  state.renderedRoute = null;
  const isDark = document.documentElement.classList.contains('dark');
  const langBtnLabel = isEn() ? 'VI · Tiếng Việt' : 'EN · English';
  const langCompactLabel = isEn() ? 'VI' : 'EN';
  const themeLabel = isDark ? t('Giao diện sáng', 'Light Theme') : t('Giao diện tối', 'Dark Theme');
  const navHtml = NAV_GROUPS.map(
    (g) => `
      <div>
        <div class="nav-group-label">${esc(translateString(g.label))}</div>
        <div class="nav-list">
          ${g.items
            .map(
              (it) => `<button type="button" class="nav-btn ${state.route === it.id ? 'active' : ''}" data-route="${esc(it.id)}">
                <span class="nav-btn-main">
                  ${NAV_ICONS[it.id] || ''}
                  <span>${esc(translateString(it.label))}</span>
                </span>
              </button>`,
            )
            .join('')}
        </div>
      </div>
    `,
  ).join('');

  root.innerHTML = `
    <div class="shell">
      <aside class="sidebar" id="fp-sidebar">
        <div class="sidebar-head">
          <a href="#overview" class="brand-wordmark" id="brand-home">
            <span class="brand-mark" aria-hidden="true">${brandMarkSvg('fp-nav-grad')}</span>
            <span>FerrousPanel</span>
          </a>
          <button type="button" class="sidebar-close-btn" id="mobile-nav-close" aria-label="${esc(t('Đóng menu', 'Close menu'))}">×</button>
        </div>
        <nav class="nav-scroll" aria-label="${esc(t('Điều hướng chính', 'Main navigation'))}">${navHtml}</nav>
        <div class="sidebar-foot">
          <div class="sidebar-mobile-actions">
            <a class="btn btn-sm" href="/FPDatabase/${state.token ? `?fp_sso=${encodeURIComponent(state.token)}` : ''}" target="_blank" rel="noopener">FPSql &amp; Database</a>
            <button type="button" class="btn btn-sm" id="sidebar-lang-btn">${esc(langBtnLabel)}</button>
            <button type="button" class="btn btn-sm" id="sidebar-theme-btn">${esc(themeLabel)}</button>
          </div>
          <div class="sidebar-foot-meta">
            <span>${esc(state.user?.username || 'admin')}</span>
            <span>·</span>
            <span class="mono">:${esc(state.user?.panelPort || state.boot.panelPort || 8443)}</span>
          </div>
          <div class="sidebar-foot-meta">
            <span>Rust Native UI</span>
            <span>·</span>
            <span class="mono">v${esc(state.boot.version || '2.5.0')}</span>
          </div>
        </div>
      </aside>
      <div class="sidebar-backdrop" id="fp-sidebar-backdrop"></div>
      <div class="workspace">
        <header class="topbar">
          <div class="topbar-progress" id="topbar-progress"></div>
          <div class="topbar-left">
            <button type="button" class="menu-toggle" id="mobile-menu-btn" aria-label="${esc(t('Mở menu', 'Open menu'))}">Menu</button>
            <div class="breadcrumb">
              <span class="breadcrumb-root">FerrousPanel</span>
              <span class="breadcrumb-sep">/</span>
              <span class="breadcrumb-curr" id="topbar-breadcrumb-curr">${esc(translateString(ROUTE_TITLES[state.route] || 'Tổng quan hệ thống'))}</span>
            </div>
          </div>
          <div class="topbar-actions">
            <button type="button" class="topbar-search-pill hide-mobile" id="topbar-cmdk-btn" title="${esc(t('Chuyển nhanh phân hệ (Ctrl+K)', 'Quick Jump (Ctrl+K)'))}">
              ${ICON_SEARCH}
              <span>${esc(t('Tìm nhanh…', 'Quick Jump…'))}</span>
              <span class="kbd-hint">Ctrl+K</span>
            </button>
            <a class="btn btn-sm hide-mobile" href="/FPDatabase/${state.token ? `?fp_sso=${encodeURIComponent(state.token)}` : ''}" target="_blank" rel="noopener">FPSql &amp; Database</a>
            <button type="button" class="icon-btn" id="topbar-refresh-btn" title="${esc(t('Làm mới dữ liệu', 'Refresh view'))}" aria-label="${esc(t('Làm mới', 'Refresh'))}">${ICON_REFRESH}</button>
            <button type="button" class="icon-btn mono" id="lang-toggle-btn" title="${esc(t('Switch to English', 'Chuyển sang Tiếng Việt'))}">${esc(langCompactLabel)}</button>
            <button type="button" class="icon-btn hide-mobile" id="theme-toggle-btn" title="${esc(themeLabel)}" aria-label="${esc(themeLabel)}">${isDark ? ICON_SUN : ICON_MOON}</button>
            <span class="topbar-sep hide-mobile" aria-hidden="true"></span>
            <button type="button" class="btn btn-sm btn-danger" id="topbar-logout-btn">${esc(t('Đăng xuất', 'Sign Out'))}</button>
          </div>
        </header>
        <main class="main-content" id="view-container"></main>
      </div>
    </div>
  `;

  document.getElementById('brand-home')?.addEventListener('click', (e) => {
    e.preventDefault();
    navigate('overview');
  });
  document.querySelectorAll('.nav-btn[data-route]').forEach((btn) => {
    btn.addEventListener('click', () => navigate(btn.dataset.route));
  });
  document.getElementById('mobile-menu-btn')?.addEventListener('click', () => {
    state.mobileNavOpen = !state.mobileNavOpen;
    updateShellChrome();
  });
  document.getElementById('mobile-nav-close')?.addEventListener('click', () => {
    state.mobileNavOpen = false;
    updateShellChrome();
  });
  document.getElementById('fp-sidebar-backdrop')?.addEventListener('click', () => {
    state.mobileNavOpen = false;
    updateShellChrome();
  });
  document.getElementById('topbar-cmdk-btn')?.addEventListener('click', openQuickJump);
  document.getElementById('topbar-refresh-btn')?.addEventListener('click', () => renderCurrentView(true));
  document.getElementById('lang-toggle-btn')?.addEventListener('click', toggleLanguage);
  document.getElementById('sidebar-lang-btn')?.addEventListener('click', toggleLanguage);
  document.getElementById('theme-toggle-btn')?.addEventListener('click', toggleTheme);
  document.getElementById('sidebar-theme-btn')?.addEventListener('click', toggleTheme);
  document.getElementById('topbar-logout-btn')?.addEventListener('click', handleLogout);

  if (isEn()) translateDomSubtree(root);
  renderCurrentView(true);
}

function renderLogin(errorMessage = '') {
  const root = document.getElementById('app');
  if (!root) return;
  const port = state.boot.panelPort || 8443;
  root.innerHTML = `
    <div class="login-shell">
      <div class="login-card">
        <div class="login-brand" style="justify-content:space-between">
          <div style="display:flex;align-items:center;gap:12px">
            <div class="brand-mark" aria-hidden="true">${brandMarkSvg('fp-login-grad')}</div>
            <div>
              <h1 class="login-title">FerrousPanel</h1>
              <p class="login-sub">VPS Control Plane · ${esc(t('Cổng', 'Port'))} <span class="mono">${esc(port)}</span></p>
            </div>
          </div>
          <button type="button" class="icon-btn mono" id="login-lang-btn" title="${esc(t('Switch to English', 'Chuyển sang Tiếng Việt'))}">${esc(isEn() ? 'VI' : 'EN')}</button>
        </div>
        ${errorMessage ? `<div class="alert-err" id="login-error">${esc(translateString(errorMessage))}</div>` : '<div id="login-error"></div>'}
        <form id="login-form">
          <div class="field">
            <label for="login-username">${esc(t('Tài khoản quản trị', 'Admin Username'))}</label>
            <input class="input" id="login-username" name="username" autocomplete="username" placeholder="admin_ferrous" required />
          </div>
          <div class="field">
            <div class="row-between" style="margin-bottom:4px">
              <label for="login-password" style="margin:0">${esc(t('Mật khẩu', 'Password'))}</label>
              <button type="button" class="fm-crumb-btn" id="login-pw-toggle" style="font-size:11.5px;padding:1px 6px">${esc(t('Hiện', 'Show'))}</button>
            </div>
            <input class="input" id="login-password" name="password" type="password" autocomplete="current-password" required />
          </div>
          <div class="field">
            <label class="checkbox-row">
              <input type="checkbox" id="login-remember" />
              <span>${esc(t('Ghi nhớ phiên đăng nhập (30 ngày)', 'Remember session (30 days)'))}</span>
            </label>
          </div>
          <button type="submit" class="btn btn-primary" style="width:100%" id="login-submit-btn">${esc(t('Đăng nhập', 'Sign In'))}</button>
        </form>
      </div>
    </div>
  `;

  document.getElementById('login-lang-btn')?.addEventListener('click', toggleLanguage);
  const pwInput = document.getElementById('login-password');
  const pwToggle = document.getElementById('login-pw-toggle');
  pwToggle?.addEventListener('click', () => {
    if (!pwInput) return;
    const isPw = pwInput.type === 'password';
    pwInput.type = isPw ? 'text' : 'password';
    pwToggle.textContent = isPw ? t('Ẩn', 'Hide') : t('Hiện', 'Show');
  });

  const form = document.getElementById('login-form');
  form?.addEventListener('submit', async (e) => {
    e.preventDefault();
    const btn = document.getElementById('login-submit-btn');
    const errEl = document.getElementById('login-error');
    const username = document.getElementById('login-username')?.value.trim() || '';
    const password = document.getElementById('login-password')?.value || '';
    const rememberMe = Boolean(document.getElementById('login-remember')?.checked);

    if (errEl) {
      errEl.className = '';
      errEl.textContent = '';
    }
    await withBusy(btn, async () => {
      try {
        const res = await api('POST', '/api/auth/login', { username, password, rememberMe });
        state.token = res.token || '';
        state.user = res.user || { username, panelPort: port };
        if (state.token) {
          if (rememberMe) {
            localStorage.setItem(TOKEN_KEY, state.token);
          } else {
            sessionStorage.setItem(TOKEN_KEY, state.token);
          }
        }
        toast(t('Đăng nhập thành công.', 'Signed in successfully.'));
        renderShell();
      } catch (err) {
        if (errEl) {
          errEl.className = 'alert-err';
          errEl.textContent = translateString(err.message || 'Sai tài khoản hoặc mật khẩu.');
        }
      }
    });
  });
}

async function bootstrap() {
  applyTheme(localStorage.getItem(THEME_KEY) || 'dark');
  installDomTranslator();
  const hashRoute = window.location.hash.replace(/^#/, '');
  if (ROUTE_TITLES[hashRoute]) {
    state.route = hashRoute;
  }

  try {
    const sess = await api('GET', '/api/auth/session');
    if (sess && sess.authenticated) {
      state.user = sess.user || { username: 'admin_ferrous', panelPort: state.boot.panelPort };
      renderShell();
      return;
    }
  } catch (_) {
    // fall through to login screen
  }
  renderLogin();
}

if (!window.__FP_BOOTSTRAPPED__) {
  window.__FP_BOOTSTRAPPED__ = true;

  document.addEventListener('click', (e) => {
    const btn = e.target?.closest?.('[data-cap-install]');
    if (!btn) return;
    const capId = btn.dataset.capInstall;
    if (!capId) return;
    withBusy(btn, async () => {
      try {
        toast('Đang tự động cài đặt gói dịch vụ hệ thống (1-Click)…');
        await installCapabilityPackages(capId);
        toast('Đã cài đặt và kích hoạt tính năng thành công.');
      } catch (err) {
        toast(err.message || 'Không thể cài đặt tự động gói dịch vụ.', 'err');
      }
    });
  });

  window.addEventListener('hashchange', () => {
    if (!state.user) return;
    const h = window.location.hash.replace(/^#/, '');
    if (ROUTE_TITLES[h] && h !== state.route) {
      closeActionMenu();
      state.route = h;
      updateShellChrome();
      try {
        window.scrollTo({ top: 0, left: 0, behavior: 'instant' });
      } catch (_) {
        window.scrollTo(0, 0);
      }
      renderCurrentView();
    }
  });

  window.addEventListener('keydown', (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
      if (state.user) {
        e.preventDefault();
        openQuickJump();
      }
      return;
    }
    if (e.key !== 'Escape') return;
    const popoverRoot = document.getElementById('popover-root');
    if (popoverRoot && popoverRoot.innerHTML) {
      e.preventDefault();
      closeActionMenu();
      return;
    }
    const confirmRoot = document.getElementById('confirm-root');
    if (confirmRoot && confirmRoot.innerHTML) {
      e.preventDefault();
      closeConfirm();
      return;
    }
    const drawerRoot = document.getElementById('drawer-root');
    if (drawerRoot && drawerRoot.innerHTML) {
      e.preventDefault();
      closeJobDrawer();
      return;
    }
    const modalRoot = document.getElementById('modal-root');
    if (modalRoot && modalRoot.innerHTML) {
      e.preventDefault();
      closeModal();
      return;
    }
    if (state.mobileNavOpen) {
      state.mobileNavOpen = false;
      updateShellChrome();
    }
  });

  bootstrap();
}
