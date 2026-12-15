// FerrousPanel Pure-Rust UI — Core Views (Overview, Websites, Files, SQL Databases)
import {
  api, esc, fmtBytes, fmtTime, fmtUptime, statusClass, badgeClass,
  toast, openModal, closeModal, confirmAction, openActionMenu, openJobDrawer, navigate, state,
  capBannerHtml, capDisabledAttr, withBusy, isActiveRender, clearRefreshTimer, t,
} from './app.js';

function normalizeDomainInput(raw) {
  return String(raw || '')
    .trim()
    .replace(/^https?:\/\//i, '')
    .split('/')[0]
    .split('?')[0]
    .split('#')[0]
    .trim()
    .replace(/\.+$/, '')
    .toLowerCase();
}

function isStaticOrPhpFramework(fw) {
  const s = String(fw || '').toLowerCase();
  return s.includes('static') || s.includes('vite') || s.includes('php');
}

function isReverseProxyFramework(fw) {
  return String(fw || '').toLowerCase().includes('reverse proxy');
}

function sparklineSvg(values, color = 'var(--accent)') {
  if (!values || values.length < 2) {
    return `<div class="empty-state" style="padding:18px 0">${esc(t('Đang thu thập mẫu telemetry…', 'Collecting live telemetry samples…'))}</div>`;
  }
  const w = 420;
  const h = 76;
  const max = Math.max(100, ...values);
  const step = w / (values.length - 1);
  const pts = values.map((v, i) => `${(i * step).toFixed(1)},${(h - (Math.min(max, Math.max(0, v)) / max) * (h - 10) - 5).toFixed(1)}`).join(' ');
  return `
    <svg class="spark-svg" viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" aria-hidden="true">
      <polyline fill="none" stroke="${color}" stroke-width="2" stroke-linejoin="round" points="${pts}" />
    </svg>
  `;
}

// ============================================================================
// 1. OVERVIEW / TELEMETRY + CAPABILITY MATRIX
// ============================================================================
export async function renderOverview(container, renderSeq = state.renderSeq) {
  const [tel, ws, apps, dbs, jobs] = await Promise.all([
    api('GET', '/api/telemetry'),
    api('GET', '/api/webserver').catch(() => null),
    api('GET', '/api/apps').catch(() => []),
    api('GET', '/api/databases').catch(() => []),
    api('GET', '/api/jobs?limit=8').catch(() => []),
  ]);

  if (!isActiveRender(renderSeq, 'overview')) return;

  const cpuPct = Number(tel.cpuUsagePercent || 0);
  const memPct = Number(tel.memoryPercent || 0);
  const diskPct = tel.diskTotalGb > 0 ? (tel.diskUsedGb / tel.diskTotalGb) * 100 : 0;
  state.telemetryHistory.push({ cpu: cpuPct, mem: memPct });
  if (state.telemetryHistory.length > 32) state.telemetryHistory.shift();

  const activeEngine = ws?.frontendEngine || ws?.frontend_engine || 'nginx';
  const loadAvg = Array.isArray(tel.loadAverage) ? tel.loadAverage.map((v) => Number(v).toFixed(2)).join(' / ') : '0.00 / 0.00 / 0.00';
  const caps = state.capabilities?.capabilities || state.capabilities?.features || [];

  container.innerHTML = `
    <div class="page-head">
      <div>
        <h1 class="page-title">Tổng quan hệ thống</h1>
        <div class="meta-line">
          <span class="mono">${esc(tel.hostname || 'vps')}</span>
          <span>·</span>
          <span class="mono">${esc(tel.publicIp || '127.0.0.1')}</span>
          <span>·</span>
          <span>${esc(tel.osVersion || 'Ubuntu LTS')}</span>
          <span>·</span>
          <span>Kernel <span class="mono">${esc(tel.kernelVersion || '—')}</span></span>
          <span>·</span>
          <span>Uptime <span class="mono">${esc(fmtUptime(tel.uptimeSeconds))}</span></span>
        </div>
      </div>
      <div class="row">
        <button type="button" class="btn btn-primary" id="ov-new-app">Triển khai Website</button>
        <button type="button" class="btn" id="ov-open-db">Quản lý SQL</button>
      </div>
    </div>

    <div class="kpi-grid">
      <div class="kpi-card">
        <div class="kpi-label">CPU (${esc(tel.cpuCores || 1)} vCPU)</div>
        <div class="kpi-val">${cpuPct.toFixed(1)}%</div>
        <div class="bar-track"><div class="bar-fill ${cpuPct > 85 ? 'err' : cpuPct > 65 ? 'warn' : 'ok'}" style="width:${Math.min(100, cpuPct)}%"></div></div>
        <div class="kpi-sub mono">Load: ${esc(loadAvg)}</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">Bộ nhớ RAM</div>
        <div class="kpi-val">${memPct.toFixed(1)}%</div>
        <div class="bar-track"><div class="bar-fill ${memPct > 85 ? 'err' : memPct > 70 ? 'warn' : 'ok'}" style="width:${Math.min(100, memPct)}%"></div></div>
        <div class="kpi-sub mono">${esc(tel.memoryUsedMb || 0)} / ${esc(tel.memoryTotalMb || 0)} MB</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">Ổ đĩa lưu trữ</div>
        <div class="kpi-val">${diskPct.toFixed(1)}%</div>
        <div class="bar-track"><div class="bar-fill ${diskPct > 85 ? 'err' : diskPct > 70 ? 'warn' : 'ok'}" style="width:${Math.min(100, diskPct)}%"></div></div>
        <div class="kpi-sub mono">${Number(tel.diskUsedGb || 0).toFixed(1)} / ${Number(tel.diskTotalGb || 0).toFixed(1)} GB</div>
      </div>
      <div class="kpi-card">
        <div class="kpi-label">Website &amp; Database</div>
        <div class="kpi-val">${Array.isArray(apps) ? apps.length : 0} / ${Array.isArray(dbs) ? dbs.length : 0}</div>
        <div class="kpi-sub">Web Engine: <strong class="mono">${esc(activeEngine)}</strong> · Mode: <span class="mono">${esc(state.capabilities?.mode || 'production')}</span></div>
      </div>
    </div>

    <div class="grid-2">
      <section class="surface">
        <div class="surface-head">
          <h2 class="surface-title">Biểu đồ tải CPU &amp; RAM trực tiếp</h2>
          <span class="meta-line"><span>CPU ${cpuPct.toFixed(1)}%</span><span>·</span><span>RAM ${memPct.toFixed(1)}%</span></span>
        </div>
        <div>
          <div class="kpi-sub" style="margin-bottom:4px">CPU (%)</div>
          ${sparklineSvg(state.telemetryHistory.map((p) => p.cpu), 'var(--accent)')}
          <div class="kpi-sub" style="margin:8px 0 4px">RAM (%)</div>
          ${sparklineSvg(state.telemetryHistory.map((p) => p.mem), 'var(--ok)')}
        </div>
      </section>

      <section class="surface">
        <div class="surface-head">
          <h2 class="surface-title">Web Server &amp; Tác vụ nền gần nhất</h2>
          <button type="button" class="btn btn-sm" id="ov-goto-ws">Cấu hình Engine</button>
        </div>
        <div class="meta-line" style="margin-bottom:12px">
          <span>Engine đang chạy: <strong class="mono">${esc(activeEngine)}</strong></span>
          <span>·</span>
          <span>Nginx: <span class="${badgeClass(ws?.nginx?.active ? 'active' : 'stopped')}">${ws?.nginx?.active ? 'Active' : 'Inactive'}</span></span>
          <span>·</span>
          <span>FerrousX: <span class="${badgeClass(ws?.ferrousx?.active ? 'active' : 'stopped')}">${ws?.ferrousx?.active ? 'Active' : 'Inactive'}</span></span>
        </div>
        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr><th>Tác vụ</th><th>Trạng thái</th><th class="right">Chi tiết</th></tr>
            </thead>
            <tbody>
              ${
                Array.isArray(jobs) && jobs.length
                  ? jobs.slice(0, 5).map((j) => `
                    <tr>
                      <td>${esc(j.title)}</td>
                      <td><span class="${badgeClass(j.status)}">${esc(j.status)}</span> <span class="mono muted" style="margin-left:4px">${esc(j.progress)}%</span></td>
                      <td class="right"><button type="button" class="btn btn-sm" data-view-job="${esc(j.id)}">Xem log</button></td>
                    </tr>`).join('')
                  : '<tr><td colspan="3" class="empty-state">Chưa có tác vụ nền nào được chạy.</td></tr>'
              }
            </tbody>
          </table>
        </div>
      </section>
    </div>

    <section class="surface">
      <div class="surface-head">
        <h2 class="surface-title">Trạng thái khả dụng phân hệ (Feature Capabilities — kiểm tra thật trên VPS)</h2>
        <span class="meta-line"><span>Tổng: <strong class="mono">${caps.length}</strong> tính năng</span></span>
      </div>
      <div class="table-wrap">
        <table class="data-table">
          <thead>
            <tr><th>Phân hệ</th><th>Trạng thái</th><th>Lý do kiểm chứng</th><th>Lệnh gợi ý</th></tr>
          </thead>
          <tbody>
            ${
              caps.length
                ? caps.map((c) => `
                  <tr>
                    <td><strong>${esc(c.label || c.name || c.id)}</strong></td>
                    <td><span class="${badgeClass(c.status)}">${esc(String(c.status || '').toUpperCase())}</span></td>
                    <td>${esc(c.reason || '—')}</td>
                    <td class="mono">${esc(c.fixHint || '—')}</td>
                  </tr>`).join('')
                : '<tr><td colspan="4" class="empty-state">Không tải được bảng trạng thái capabilities.</td></tr>'
            }
          </tbody>
        </table>
      </div>
    </section>
  `;

  document.getElementById('ov-new-app')?.addEventListener('click', () => navigate('apps'));
  document.getElementById('ov-open-db')?.addEventListener('click', () => navigate('databases'));
  document.getElementById('ov-goto-ws')?.addEventListener('click', () => navigate('webserver'));
  container.querySelectorAll('[data-view-job]').forEach((btn) => {
    btn.addEventListener('click', () => openJobDrawer(btn.dataset.viewJob));
  });

  clearRefreshTimer();
  state.refreshTimer = setTimeout(async () => {
    if (!isActiveRender(renderSeq, 'overview')) return;
    const overlayOpen = Boolean(
      document.getElementById('modal-root')?.innerHTML ||
      document.getElementById('confirm-root')?.innerHTML ||
      document.getElementById('popover-root')?.innerHTML,
    );
    if (overlayOpen) {
      if (isActiveRender(renderSeq, 'overview')) {
        state.refreshTimer = setTimeout(() => {
          if (isActiveRender(renderSeq, 'overview')) renderOverview(container, renderSeq).catch(() => {});
        }, 15000);
      }
      return;
    }
    const y = window.scrollY;
    try {
      await renderOverview(container, renderSeq);
      if (isActiveRender(renderSeq, 'overview')) {
        window.scrollTo(0, y);
      }
    } catch (_) {
      if (isActiveRender(renderSeq, 'overview')) {
        state.refreshTimer = setTimeout(() => {
          if (isActiveRender(renderSeq, 'overview')) renderOverview(container, renderSeq).catch(() => {});
        }, 15000);
      }
    }
  }, 15000);
}

// ============================================================================
// 2. WEBSITES & APPS + 1-CLICK TEMPLATES + SITE SETTINGS
// ============================================================================
const RUNTIME_GROUPS = [
  {
    labelVi: 'Tĩnh, SPA & PHP-FPM',
    labelEn: 'Static, SPA & PHP-FPM',
    items: [
      'Static HTML / SPA',
      'Vite + React 19 / Vue 3 SPA',
      'PHP 8.3-FPM',
    ],
  },
  {
    labelVi: 'SSR & JS/TS Runtime (Bun · Zero-Node)',
    labelEn: 'SSR & JS/TS Runtimes (Bun · Zero-Node)',
    items: [
      'Next.js 15 (React SSR)',
      'Nuxt 3 (Vue 3 SSR)',
      'SvelteKit 2 (Svelte 5)',
      'Astro 5 (Hybrid / Static)',
      'Remix / React Router v7',
      'NestJS 10 (TypeScript API)',
      'Bun / ElysiaJS (TypeScript)',
      'Deno 2 (TypeScript / Fresh)',
    ],
  },
  {
    labelVi: 'Backend & Native Daemons',
    labelEn: 'Backend & Native Daemons',
    items: [
      'Axum (Rust)',
      'Actix-Web (Rust)',
      'Python / FastAPI',
      'Go / Fiber',
    ],
  },
  {
    labelVi: 'Reverse Proxy / Docker / Upstream',
    labelEn: 'Reverse Proxy / Docker / Upstream',
    items: [
      'Reverse Proxy (Upstream Port)',
    ],
  },
];

function openDeleteWebsiteModal(app, container) {
  const hasLinkedDb = Boolean(app.linkedDbName);
  openModal(
    t(`Xóa Website: ${app.domain}`, `Delete Website: ${app.domain}`),
    `
      <p class="page-desc" style="margin-bottom:14px;color:var(--text-secondary)">
        ${t(
          `Xác nhận gỡ cấu hình VirtualHost${app.systemdUnit ? `, dừng dịch vụ <code class="mono">${esc(app.systemdUnit)}</code>` : ''} và xóa bản ghi website <strong>${esc(app.domain)}</strong> khỏi Panel.`,
          `Remove the VirtualHost configuration${app.systemdUnit ? `, stop service <code class="mono">${esc(app.systemdUnit)}</code>,` : ''} and delete <strong>${esc(app.domain)}</strong> from FerrousPanel.`,
        )}
      </p>
      <div class="surface-subtle" style="display:flex;flex-direction:column;gap:10px;margin-bottom:16px">
        <label class="checkbox-row">
          <input type="checkbox" id="del-app-files-chk" />
          <span>${t('Xóa vĩnh viễn toàn bộ mã nguồn trên đĩa', 'Permanently delete all website files on disk')} (<code class="mono">${esc(app.workingDir || `/www/wwwroot/${app.domain}`)}</code>)</span>
        </label>
        ${
          hasLinkedDb
            ? `<label class="checkbox-row">
                <input type="checkbox" id="del-app-db-chk" />
                <span>${t('Xóa luôn cơ sở dữ liệu đi kèm', 'Also DROP linked SQL database')} (<code class="mono">${esc(app.linkedDbName)}</code>)</span>
              </label>`
            : ''
        }
      </div>
      <div class="row" style="justify-content:flex-end;gap:8px">
        <button type="button" class="btn" id="del-app-cancel">${esc(t('Hủy', 'Cancel'))}</button>
        <button type="button" class="btn btn-danger" id="del-app-confirm">${esc(t('Xóa Website', 'Delete Website'))}</button>
      </div>
    `,
    {
      small: true,
      onMount(body) {
        body.querySelector('#del-app-cancel')?.addEventListener('click', () => closeModal({ force: true }));
        const confirmBtn = body.querySelector('#del-app-confirm');
        confirmBtn?.addEventListener('click', () =>
          withBusy(confirmBtn, async () => {
            const delFiles = Boolean(body.querySelector('#del-app-files-chk')?.checked);
            const delDb = Boolean(body.querySelector('#del-app-db-chk')?.checked);
            try {
              await api(
                'DELETE',
                `/api/apps/${encodeURIComponent(app.id)}?deleteFiles=${delFiles}&deleteDb=${delDb}`,
              );
              closeModal({ force: true });
              toast(
                t(
                  `Đã xóa website ${app.domain}${delFiles ? ' cùng mã nguồn' : ''}${delDb ? ' và CSDL' : ''}.`,
                  `Deleted website ${app.domain}${delFiles ? ' with files' : ''}${delDb ? ' and database' : ''}.`,
                ),
              );
              await renderApps(container);
            } catch (err) {
              toast(err.message, 'err');
            }
          }),
        );
      },
    },
  );
}

export async function renderApps(container, renderSeq = state.renderSeq) {
  const [apps, templates, allDbs] = await Promise.all([
    api('GET', '/api/apps'),
    api('GET', '/api/oneclick/templates').catch(() => []),
    api('GET', '/api/databases').catch(() => []),
  ]);
  if (!isActiveRender(renderSeq, 'apps')) return;

  const appList = Array.isArray(apps) ? apps : [];
  const tplList = Array.isArray(templates) ? templates : [];
  let searchTerm = '';
  let activeTab = 'sites';

  function resolveAppDbTool(appItem) {
    if (!appItem.linkedDbName) return null;
    const matched = (Array.isArray(allDbs) ? allDbs : []).find(
      (d) => d.name === appItem.linkedDbName || d.linkedAppId === appItem.id,
    );
    const eng = String(matched?.engine || '').toLowerCase();
    if (eng.includes('postgre')) {
      return {
        label: 'pgAdmin',
        href: '/pgadmin/',
      };
    }
    if (eng.includes('sqlite')) {
      const dbId = matched?.id ? `?db=${encodeURIComponent(matched.id)}` : '';
      return {
        label: 'FPSql',
        href: `/FPDatabase/${dbId}`,
      };
    }
    return {
      label: 'Myphpadmin',
      href: `/phpmyadmin/?db=${encodeURIComponent(appItem.linkedDbName)}`,
    };
  }

  function getFilteredApps() {
    const q = searchTerm.trim().toLowerCase();
    if (!q) return appList;
    return appList.filter(
      (a) =>
        String(a.domain || '').toLowerCase().includes(q) ||
        String(a.name || '').toLowerCase().includes(q) ||
        String(a.framework || '').toLowerCase().includes(q) ||
        (Array.isArray(a.aliases) && a.aliases.some((al) => String(al).toLowerCase().includes(q))),
    );
  }

  function buildRowsHtml(filtered) {
    if (!filtered.length) {
      return `<tr><td colspan="5" class="empty-state">${esc(
        searchTerm.trim()
          ? t('Không tìm thấy website nào khớp từ khóa.', 'No websites match your search filter.')
          : t('Chưa có website nào. Nhấn "Thêm Website mới" để triển khai.', 'No websites yet. Click "Add New Website" to deploy.'),
      )}</td></tr>`;
    }
    return filtered
      .map((a) => {
        const dbTool = resolveAppDbTool(a);
        const siteUrl = `${a.sslEnabled ? 'https' : 'http'}://${a.domain}`;
        const showPort = !isStaticOrPhpFramework(a.framework) && Number(a.internalPort) > 0;
        const aliasCount = Array.isArray(a.aliases) ? a.aliases.length : 0;
        const isFcms = a.cmsKind === 'ferrous-cms';
        const sslBadgeCls = a.sslEnabled ? 'badge badge-ok' : 'badge badge-muted';
        const sslBadgeLabel = a.sslEnabled
          ? (a.forceHttps ? 'HTTPS · 301' : 'HTTPS')
          : 'HTTP';
        return `
          <tr>
            <td>
              <div class="row" style="gap:7px;flex-wrap:wrap">
                <a href="${esc(siteUrl)}" target="_blank" rel="noopener noreferrer" style="color:var(--text);font-weight:700;text-decoration:none">${esc(a.domain)} ↗</a>
                ${isFcms ? `<span class="badge badge-ok">FerrousCMS</span>` : ''}
                ${a.systemUser ? `<span class="badge badge-muted mono" title="${esc(t('Chạy tách biệt bằng user Linux riêng (không chạy root)', 'Isolated dedicated Linux user (non-root)'))}">uid:${esc(a.systemUser)}</span>` : ''}
                ${aliasCount > 0 ? `<span class="badge badge-muted" title="${esc(a.aliases.join(', '))}">+${aliasCount} alias</span>` : ''}
              </div>
              <div class="meta-line" style="margin-top:2px">
                <span>${esc(a.name)}</span>
                <span>·</span>
                <span class="mono">${esc(a.workingDir || '')}</span>
                ${dbTool ? `<span>·</span><a href="${esc(dbTool.href)}" target="_blank" rel="noopener noreferrer" class="mono" style="color:var(--accent)">DB: ${esc(a.linkedDbName)} (${esc(dbTool.label)})</a>` : ''}
              </div>
            </td>
            <td>
              <div style="font-weight:500">${esc(a.framework)}</div>
              <div class="meta-line" style="margin-top:3px">
                <span class="mono">${esc(a.webServerEngine || 'nginx')}</span>
                <span>·</span>
                <span class="${sslBadgeCls}">${esc(sslBadgeLabel)}</span>
                ${a.rateLimitRps ? `<span>·</span><span class="mono">${esc(a.rateLimitRps)} rps</span>` : ''}
              </div>
            </td>
            <td>
              <span class="${badgeClass(a.status)}">${esc(a.status)}</span>
              ${a.pid ? `<div class="meta-line mono" style="margin-top:3px">PID ${esc(a.pid)}</div>` : ''}
            </td>
            <td class="mono">${showPort ? `127.0.0.1:${esc(a.internalPort)}` : '<span class="muted">—</span>'}</td>
            <td class="right">
              <div class="row" style="justify-content:flex-end;gap:5px;flex-wrap:nowrap">
                <button type="button" class="btn btn-sm" data-app-files="${esc(a.id)}">${esc(t('Tệp', 'Files'))}</button>
                ${isFcms ? `<button type="button" class="btn btn-sm btn-primary" data-app-cms="${esc(a.id)}" title="${esc(t('Trạng thái /healthz, Sao lưu .tar.zst và Cập nhật Migrate FerrousCMS', 'FerrousCMS /healthz status, .tar.zst backup, and migration update'))}">CMS</button>` : ''}
                ${!isFcms && !isReverseProxyFramework(a.framework) ? `<button type="button" class="btn btn-sm" data-app-zeronode="${esc(a.id)}" title="${esc(t('Kiểm tra & Build mã nguồn bằng Bun + Tailwind Oxide (Zero-Node)', 'Inspect & Build app source with Bun + Tailwind Oxide (Zero-Node)'))}">⚡ Zero-Node</button>` : ''}
                ${dbTool ? `<a class="btn btn-sm" href="${esc(dbTool.href)}" target="_blank" rel="noopener noreferrer">${esc(dbTool.label)}</a>` : ''}
                <button type="button" class="btn btn-sm ${a.sslEnabled ? '' : 'btn-primary'}" data-app-ssl="${esc(a.id)}">SSL</button>
                <button type="button" class="btn btn-sm" data-app-settings="${esc(a.id)}">${esc(t('Cài đặt', 'Settings'))}</button>
                <button type="button" class="icon-btn mono" data-app-more="${esc(a.id)}" title="${esc(t('Thêm thao tác', 'More actions'))}" aria-label="${esc(t('Thêm thao tác', 'More actions'))}">⋯</button>
              </div>
            </td>
          </tr>`;
      })
      .join('');
  }

  function runServiceAction(appItem, action) {
    return (async () => {
      try {
        await api('POST', `/api/apps/${encodeURIComponent(appItem.id)}/action`, { action });
        toast(
          t(
            `Đã thực hiện ${action} dịch vụ cho ${appItem.domain}.`,
            `Completed service ${action} for ${appItem.domain}.`,
          ),
        );
        await renderApps(container);
      } catch (err) {
        toast(err.message, 'err');
      }
    })();
  }

  function runBackgroundJob(appItem, jobKind) {
    return (async () => {
      try {
        const job = await api('POST', `/api/jobs/apps/${encodeURIComponent(appItem.id)}/${jobKind}`, {});
        toast(t(`Đã xếp hàng tác vụ: ${job.title}`, `Queued background job: ${job.title}`));
        openJobDrawer(job.id);
      } catch (err) {
        toast(err.message, 'err');
      }
    })();
  }

  function runHttpProbe(appItem) {
    return (async () => {
      try {
        const res = await api('POST', `/api/apps/${encodeURIComponent(appItem.id)}/test-http`, {});
        toast(`HTTP ${res.statusCode || 200} · ${res.latencyMs || 0} ms · ${res.protocol || 'HTTP/1.1'}`);
      } catch (err) {
        toast(err.message, 'err');
      }
    })();
  }

  function bindTableRowEvents(tbodyEl) {
    if (!tbodyEl) return;

    tbodyEl.querySelectorAll('[data-app-files]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const targetId = btn.dataset.appFiles || '';
        state.selectedFileAppId = targetId;
        try { sessionStorage.setItem('fp_files_app_id', targetId); } catch (_) {}
        navigate('files');
      });
    });

    tbodyEl.querySelectorAll('[data-app-cms]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const appItem = appList.find((x) => x.id === btn.dataset.appCms);
        if (appItem) openFerrousCmsModal(appItem, () => renderApps(container));
      });
    });

    tbodyEl.querySelectorAll('[data-app-zeronode]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const appItem = appList.find((x) => x.id === btn.dataset.appZeronode);
        if (appItem) openZeroNodeModal(appItem, () => renderApps(container));
      });
    });

    tbodyEl.querySelectorAll('[data-app-ssl]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const appItem = appList.find((x) => x.id === btn.dataset.appSsl);
        if (appItem) openSslManagerModal(appItem, container);
      });
    });

    tbodyEl.querySelectorAll('[data-app-settings]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const appItem = appList.find((x) => x.id === btn.dataset.appSettings);
        if (appItem) openSiteSettingsModal(appItem, container);
      });
    });

    tbodyEl.querySelectorAll('[data-app-more]').forEach((btn) => {
      btn.addEventListener('click', (ev) => {
        ev.stopPropagation();
        const appItem = appList.find((x) => x.id === btn.dataset.appMore);
        if (!appItem) return;
        const siteUrl = `${appItem.sslEnabled ? 'https' : 'http'}://${appItem.domain}`;
        const hasDaemon = Boolean(appItem.systemdUnit);
        const isStopped = String(appItem.status || '').toLowerCase() === 'stopped';
        const menuItems = [
          {
            label: t('Mở Website trong tab mới ↗', 'Open Website in new tab ↗'),
            onClick: () => window.open(siteUrl, '_blank', 'noopener,noreferrer'),
          },
          {
            label: t('Cấu hình Vhost & Nhật ký', 'Vhost Config & Logs'),
            onClick: () => openVhostLogsModal(appItem, container),
          },
          {
            label: t('Kiểm tra phản hồi HTTP', 'Probe HTTP Response'),
            onClick: () => runHttpProbe(appItem),
          },
        ];

        if (appItem.cmsKind === 'ferrous-cms') {
          menuItems.push({ sep: true });
          menuItems.push(
            {
              label: t('Mở quản trị FerrousCMS (/admin) ↗', 'Open FerrousCMS Admin (/admin) ↗'),
              onClick: () => window.open(`${siteUrl}/admin`, '_blank', 'noopener,noreferrer'),
            },
            {
              label: t('FerrousCMS: Health, Backup & Update', 'FerrousCMS: Health, Backup & Update'),
              hint: appItem.systemUser || 'fcms',
              onClick: () => openFerrousCmsModal(appItem, () => renderApps(container)),
            },
          );
        }

        if (hasDaemon) {
          menuItems.push({ sep: true });
          if (isStopped) {
            menuItems.push({
              label: t('Khởi động dịch vụ (Start)', 'Start Service'),
              hint: 'systemd',
              onClick: () => runServiceAction(appItem, 'start'),
            });
          } else {
            menuItems.push(
              {
                label: t('Khởi động lại (Restart)', 'Restart Service'),
                hint: 'systemd',
                onClick: () => runServiceAction(appItem, 'restart'),
              },
              {
                label: t('Tạm dừng dịch vụ (Stop)', 'Stop Service'),
                onClick: () => runServiceAction(appItem, 'stop'),
              },
            );
          }
        }

        if (!isReverseProxyFramework(appItem.framework)) {
          menuItems.push({ sep: true });
          menuItems.push({
            label: t('⚡ Zero-Node Build & Runtime Inspector', '⚡ Zero-Node Build & Runtime Inspector'),
            hint: 'Bun / Tailwind',
            onClick: () => openZeroNodeModal(appItem, () => renderApps(container)),
          });
          menuItems.push({
            label: t('Build lại ứng dụng (Rebuild)', 'Rebuild Application'),
            onClick: () => runBackgroundJob(appItem, 'rebuild'),
          });
          if (appItem.gitRepoUrl) {
            menuItems.push({
              label: 'Git Pull & Deploy',
              hint: appItem.gitBranch || 'main',
              onClick: () => runBackgroundJob(appItem, 'git-deploy'),
            });
          }
        }

        menuItems.push(
          { sep: true },
          {
            label: t('Xóa Website…', 'Delete Website…'),
            danger: true,
            onClick: () => openDeleteWebsiteModal(appItem, container),
          },
        );

        openActionMenu(btn, menuItems);
      });
    });
  }

  function updateAppsTableOnly() {
    const filtered = getFilteredApps();
    const tbody = document.getElementById('apps-tbody');
    const countEl = document.getElementById('apps-total-count');
    if (countEl) countEl.textContent = String(filtered.length);
    if (tbody) {
      tbody.innerHTML = buildRowsHtml(filtered);
      bindTableRowEvents(tbody);
    }
  }

  function draw() {
    const filtered = getFilteredApps();

    container.innerHTML = `
      <div class="page-head">
        <div>
          <h1 class="page-title">${esc(t('Website & Ứng dụng', 'Websites & Apps'))}</h1>
          <p class="page-desc">${esc(t('Quản lý triển khai website Rust, PHP, Python, Go, Bun/JS/CSS, Reverse Proxy, đồng bộ SQL (Myphpadmin / pgAdmin / FPSql) và chứng chỉ SSL tự động trên cổng 80/443.', 'Manage Rust, PHP, Python, Go, Zero-Node.js Bun/JS/CSS, and Reverse Proxy websites, SQL studio links (Myphpadmin / pgAdmin / FPSql), and automated SSL on ports 80/443.'))}</p>
        </div>
        <div class="row">
          <div class="tabs">
            <button type="button" class="tab-btn ${activeTab === 'sites' ? 'active' : ''}" id="tab-sites">${esc(t('Danh sách', 'Websites'))} (${appList.length})</button>
            <button type="button" class="tab-btn ${activeTab === 'oneclick' ? 'active' : ''}" id="tab-oneclick">${esc(t('Triển khai 1-Click', '1-Click Deploy'))} (${tplList.length})</button>
          </div>
          <button type="button" class="btn btn-primary" id="btn-deploy-app">+ ${esc(t('Thêm Website mới', 'Add New Website'))}</button>
        </div>
      </div>

      ${capBannerHtml(['ssl_certbot', 'zero_node_toolchain'])}

      ${activeTab === 'sites' ? `
        <section class="surface">
          <div class="surface-head">
            <input type="search" class="input" id="apps-search" style="max-width:340px" placeholder="${esc(t('Tìm theo tên miền, alias, ứng dụng hoặc framework…', 'Search domain, alias, app name, or framework…'))}" value="${esc(searchTerm)}" />
            <span class="meta-line"><span>${esc(t('Hiển thị:', 'Showing:'))} <strong class="mono" id="apps-total-count">${filtered.length}</strong> / ${appList.length} website</span></span>
          </div>
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>${esc(t('Tên miền / Ứng dụng', 'Domain / Application'))}</th>
                  <th>Framework &amp; Engine</th>
                  <th>${esc(t('Trạng thái', 'Status'))}</th>
                  <th>${esc(t('Upstream nội bộ', 'Upstream'))}</th>
                  <th class="right">${esc(t('Thao tác', 'Actions'))}</th>
                </tr>
              </thead>
              <tbody id="apps-tbody">
                ${buildRowsHtml(filtered)}
              </tbody>
            </table>
          </div>
        </section>
      ` : `
        <div class="grid-3">
          ${
            tplList.length
              ? tplList.map((tpl) => `
                <div class="surface">
                  <div class="surface-head">
                    <h3 class="surface-title">${esc(tpl.name)}</h3>
                    <span class="badge badge-muted mono">${esc(tpl.version || tpl.category || 'App')}</span>
                  </div>
                  <p class="page-desc" style="margin-bottom:12px">${esc(tpl.description || '')}</p>
                  <div class="meta-line" style="margin-bottom:14px">
                    <span>${esc(tpl.category || 'App')}</span>
                    <span>·</span>
                    <span>${esc(tpl.requiresDb && tpl.requiresDb !== 'None' ? `CSDL: ${tpl.requiresDb}` : (tpl.popularScore || tpl.framework || 'Static'))}</span>
                  </div>
                  <button type="button" class="btn btn-primary btn-sm" data-oc-deploy="${esc(tpl.id)}" data-oc-name="${esc(tpl.name)}" data-oc-db="${esc(tpl.requiresDb || 'None')}">${esc(t('Triển khai ngay', 'Deploy Now'))}</button>
                </div>`).join('')
              : '<div class="surface"><div class="empty-state">Không có mẫu 1-Click nào khả dụng.</div></div>'
          }
        </div>
      `}
    `;

    document.getElementById('tab-sites')?.addEventListener('click', () => { activeTab = 'sites'; draw(); });
    document.getElementById('tab-oneclick')?.addEventListener('click', () => { activeTab = 'oneclick'; draw(); });
    document.getElementById('apps-search')?.addEventListener('input', (e) => {
      searchTerm = e.target.value;
      updateAppsTableOnly();
    });
    document.getElementById('btn-deploy-app')?.addEventListener('click', () => openDeployModal(container, appList));

    bindTableRowEvents(document.getElementById('apps-tbody'));

    container.querySelectorAll('[data-oc-deploy]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const requiresDb = btn.dataset.ocDb && btn.dataset.ocDb !== 'None' ? btn.dataset.ocDb : '';
        const isWp = btn.dataset.ocDeploy === 'tpl-wordpress-fpm';
        const isFcms = btn.dataset.ocDeploy === 'tpl-ferrous-cms';
        const hasAdminFields = isWp || isFcms;
        openModal(`Triển khai 1-Click: ${btn.dataset.ocName}`, `
          <form id="oc-form">
            <div id="oc-form-err"></div>
            <div class="field">
              <label for="oc-domain">Tên miền triển khai</label>
              <input class="input mono" id="oc-domain" name="domain" inputmode="url" autocapitalize="none" autocorrect="off" spellcheck="false" placeholder="${isFcms ? 'news.example.vn' : 'blog.example.com'}" required />
            </div>
            <div class="field">
              <label for="oc-title">Tiêu đề trang</label>
              <input class="input" id="oc-title" name="siteTitle" value="${esc(isFcms ? 'FerrousCMS Site' : btn.dataset.ocName)}" />
            </div>
            ${
              isFcms
                ? `<div class="form-grid">
                    <div class="field">
                      <label for="oc-cms-profile">Loại trang (CMS Profile)</label>
                      <select class="select" id="oc-cms-profile" name="cmsProfile">
                        <option value="news">News &amp; Blog (Tin tức, RSS, Sitemap)</option>
                        <option value="shop">Online Shop (Giỏ hàng, Đơn hàng, VietQR)</option>
                        <option value="company">Company Landing (Hero, Bảng giá, FAQ, Liên hệ)</option>
                        <option value="portfolio">Portfolio (Dự án, Gallery, Case Study)</option>
                      </select>
                    </div>
                    <div class="field">
                      <label for="oc-web-engine">Web Server Reverse Proxy</label>
                      <select class="select" id="oc-web-engine" name="webServerEngine">
                        <option value="FerrousX (Rust Web Server)">FerrousX (Pure-Rust HTTP/2 + TLS)</option>
                        <option value="Nginx 1.26">Nginx 1.26</option>
                      </select>
                    </div>
                  </div>`
                : `<div class="field">
                    <label for="oc-web-engine">Web Server Engine</label>
                    <select class="select" id="oc-web-engine" name="webServerEngine">
                      <option value="FerrousX (Rust Web Server)">FerrousX (Pure-Rust Web Server)</option>
                      <option value="Nginx 1.26">Nginx 1.26</option>
                    </select>
                  </div>`
            }
            <div class="field">
              <label for="oc-email">Email quản trị (dùng cho SSL / Admin Website)</label>
              <input class="input" id="oc-email" name="adminEmail" type="email" inputmode="email" autocapitalize="none" placeholder="admin@example.com" />
            </div>
            ${
              hasAdminFields
                ? `<div class="form-grid">
                    <div class="field">
                      <label for="oc-admin-user">Tài khoản Admin ${isFcms ? 'FerrousCMS' : 'WordPress'}</label>
                      <input class="input mono" id="oc-admin-user" name="adminUser" value="admin" autocapitalize="none" autocorrect="off" spellcheck="false" placeholder="admin" />
                    </div>
                    <div class="field">
                      <label for="oc-admin-pass">Mật khẩu Admin (để trống = tự sinh bảo mật${isFcms ? ', ≥ 10 ký tự' : ''})</label>
                      <input class="input mono" id="oc-admin-pass" name="adminPassword" type="password" placeholder="${isFcms ? 'Tự sinh mật khẩu mạnh 18 ký tự' : 'Tự động tạo mật khẩu mạnh 16 ký tự'}" />
                    </div>
                  </div>`
                : ''
            }
            ${
              isFcms
                ? ''
                : `<div class="field">
                    <label for="oc-source-url">URL nguồn tài nguyên bên ngoài (tùy chọn: .git / .tar.gz / .zip)</label>
                    <input class="input" id="oc-source-url" name="sourceUrl" inputmode="url" autocapitalize="none" autocorrect="off" spellcheck="false" placeholder="https://... (để trống để dùng nguồn chuẩn của mẫu)" />
                  </div>`
            }
            ${
              requiresDb
                ? `<div class="field">
                    <label class="checkbox-row">
                      <input type="checkbox" name="createDb" checked />
                      <span>Tự động tạo cơ sở dữ liệu (${esc(requiresDb)}), cấu hình kết nối${isWp ? ' &amp; tự động cài đặt hoàn chỉnh WordPress (bảng CSDL + Admin)' : isFcms ? ' (bỏ chọn để dùng SQLite 3 WAL nhẹ tại chỗ)' : ''}</span>
                    </label>
                  </div>`
                : ''
            }
            <div class="field">
              <label class="checkbox-row">
                <input type="checkbox" name="autoInstallDeps" checked />
                <span>Tự động nạp tài nguyên &amp; runtime từ bên ngoài (${isFcms ? 'binary FerrousCMS &amp; PostgreSQL 17 nếu chưa có' : 'PHP-FPM, MariaDB/PostgreSQL, Bun, Tailwind, Cargo, Git nếu máy chủ chưa cài'})</span>
              </label>
            </div>
            <div class="field">
              <label class="checkbox-row">
                <input type="checkbox" name="enableSsl" checked />
                <span>Bật HTTPS / SSL ngay (tự động cấp Let's Encrypt hoặc chứng chỉ OpenSSL X.509 cho Cloudflare Full SSL)</span>
              </label>
            </div>
            <div id="oc-progress-note" class="muted" style="font-size:12px;margin-top:8px;display:none"></div>
            <div class="row" style="justify-content:flex-end;margin-top:16px">
              <button type="submit" class="btn btn-primary" id="oc-submit-btn">Bắt đầu triển khai</button>
            </div>
          </form>
        `, {
          onMount(body) {
            const domInp = body.querySelector('#oc-domain');
            domInp?.addEventListener('blur', () => {
              domInp.value = normalizeDomainInput(domInp.value);
            });
            body.querySelector('#oc-form')?.addEventListener('submit', async (e) => {
              e.preventDefault();
              const sub = body.querySelector('#oc-submit-btn');
              const errBox = body.querySelector('#oc-form-err');
              const progNote = body.querySelector('#oc-progress-note');
              if (errBox) {
                errBox.className = '';
                errBox.textContent = '';
              }
              await withBusy(sub, async () => {
                const fd = new FormData(e.target);
                const domain = normalizeDomainInput(fd.get('domain'));
                if (domInp) domInp.value = domain;
                const autoInstallDeps = fd.get('autoInstallDeps') === 'on';
                const sourceUrl = String(fd.get('sourceUrl') || '').trim();
                const adminUser = String(fd.get('adminUser') || '').trim();
                const adminPassword = String(fd.get('adminPassword') || '').trim();
                const cmsProfile = String(fd.get('cmsProfile') || '').trim();
                const webServerEngine = String(fd.get('webServerEngine') || '').trim();
                if (progNote) {
                  progNote.style.display = 'block';
                  progNote.textContent = isFcms
                    ? 'Đang tạo user Linux tách biệt (fcms_<slug>), cấu hình systemd + reverse proxy, CSDL và khởi tạo FerrousCMS...'
                    : autoInstallDeps
                      ? 'Đang tự động nạp tài nguyên/runtime, tạo CSDL và cài đặt hoàn chỉnh website (có thể mất 30–90 giây ở lần đầu)...'
                      : 'Đang triển khai và cài đặt hoàn chỉnh ứng dụng...';
                }
                try {
                  const created = await api('POST', '/api/oneclick/deploy', {
                    templateId: btn.dataset.ocDeploy,
                    domain,
                    siteTitle: String(fd.get('siteTitle') || '').trim(),
                    adminEmail: String(fd.get('adminEmail') || '').trim(),
                    adminUser: adminUser || undefined,
                    adminPassword: adminPassword || undefined,
                    enableSsl: fd.get('enableSsl') === 'on',
                    createDb: requiresDb ? fd.get('createDb') === 'on' : false,
                    webServerEngine: webServerEngine || undefined,
                    autoInstallDeps,
                    sourceUrl: sourceUrl || undefined,
                    cmsProfile: cmsProfile || undefined,
                  }, { timeoutMs: 240000, keepAlive: true });
                  closeModal({ force: true });
                  toast(`Đã triển khai 1-Click ${btn.dataset.ocName} cho ${domain}.`);
                  await renderApps(container);
                  if (created?.setupSummary) {
                    const s = created.setupSummary;
                    const adminTitle = isFcms ? 'FerrousCMS Admin' : 'WP-Admin';
                    openModal(`Hoàn tất cài đặt Website: ${domain}`, `
                      <div class="${s.autoInstalled ? 'alert-ok' : 'alert-warn'}" style="margin-bottom:14px">
                        ${esc(s.message || 'Triển khai hoàn tất.')}
                      </div>
                      <div class="kv-grid" style="margin-bottom:14px">
                        <div class="kv-item">
                          <span class="kv-label">Địa chỉ Website</span>
                          <span class="kv-value mono"><a href="${esc(s.siteUrl)}" target="_blank" rel="noopener noreferrer">${esc(s.siteUrl)}</a></span>
                        </div>
                        <div class="kv-item">
                          <span class="kv-label">Trang Quản trị (${esc(adminTitle)})</span>
                          <span class="kv-value mono"><a href="${esc(s.adminUrl)}" target="_blank" rel="noopener noreferrer">${esc(s.adminUrl)}</a></span>
                        </div>
                        <div class="kv-item">
                          <span class="kv-label">Tài khoản Admin</span>
                          <span class="kv-value mono"><strong>${esc(s.adminUser || 'admin')}</strong></span>
                        </div>
                        <div class="kv-item">
                          <span class="kv-label">Mật khẩu Admin (hiển thị 1 lần)</span>
                          <span class="kv-value mono"><strong class="status-ok">${esc(s.adminPassword || '(đã cấu hình)')}</strong></span>
                        </div>
                        <div class="kv-item">
                          <span class="kv-label">Email Quản trị</span>
                          <span class="kv-value mono">${esc(s.adminEmail || '—')}</span>
                        </div>
                        <div class="kv-item">
                          <span class="kv-label">Cơ sở dữ liệu &amp; Cô lập</span>
                          <span class="kv-value mono">${esc(s.dbName || '—')} (user: ${esc(s.dbUser || '—')})${created.systemUser ? ` · Linux UID: ${esc(created.systemUser)}` : ''}</span>
                        </div>
                      </div>
                      <div class="row" style="justify-content:flex-end;gap:10px">
                        <a class="btn" href="${esc(s.siteUrl)}" target="_blank" rel="noopener noreferrer">Mở Website</a>
                        <a class="btn btn-primary" href="${esc(s.adminUrl)}" target="_blank" rel="noopener noreferrer">Đăng nhập ${esc(adminTitle)}</a>
                      </div>
                    `);
                  }
                } catch (err) {
                  if (progNote) progNote.style.display = 'none';
                  if (errBox) {
                    errBox.className = 'alert-err';
                    errBox.textContent = err.message || 'Triển khai 1-Click thất bại.';
                  }
                  toast(err.message, 'err');
                }
              });
            });
          },
        });
      });
    });
  }

  draw();
}

function openFerrousCmsModal(app, onRefresh) {
  const siteUrl = `${app.sslEnabled ? 'https' : 'http'}://${app.domain}`;
  openModal(`FerrousCMS Manager — ${app.domain}`, `
    <div id="fcms-modal-body">
      <div class="muted" style="font-size:12px;margin-bottom:12px">
        ${esc(t('Đang kiểm tra /healthz trên cổng nội bộ', 'Probing /healthz on internal loopback'))} 127.0.0.1:${esc(app.internalPort)}…
      </div>
    </div>
  `, {
    onMount(body) {
      const mount = body.querySelector('#fcms-modal-body');
      let lastBackup = null;
      let lastUpdate = null;

      async function loadHealth() {
        let health = null;
        try {
          health = await api('GET', `/api/apps/${encodeURIComponent(app.id)}/cms/health`);
        } catch (err) {
          health = { reachable: false, status: 'error', error: err.message };
        }
        render(health);
      }

      function render(health) {
        if (!mount) return;
        const ok = Boolean(health?.reachable && health?.status === 'ok');
        const modules = Array.isArray(health?.activeModules) && health.activeModules.length
          ? health.activeModules.join(', ')
          : '—';
        mount.innerHTML = `
          <div class="${ok ? 'alert-ok' : 'alert-warn'}" style="margin-bottom:14px">
            <strong>${ok ? 'FerrousCMS Healthy (/healthz OK)' : 'FerrousCMS chưa phản hồi /healthz'}</strong>
            ${health?.error ? `<div class="mono" style="font-size:12px;margin-top:4px">${esc(health.error)}</div>` : ''}
          </div>
          <div class="kv-grid" style="margin-bottom:14px">
            <div class="kv-item">
              <span class="kv-label">Linux User (Isolated)</span>
              <span class="kv-value mono">${esc(health?.systemUser || app.systemUser || 'fcms')}</span>
            </div>
            <div class="kv-item">
              <span class="kv-label">Loopback / Engine</span>
              <span class="kv-value mono">127.0.0.1:${esc(app.internalPort)} · ${esc(app.webServerEngine || 'FerrousX')}</span>
            </div>
            <div class="kv-item">
              <span class="kv-label">Phiên bản / DB Driver</span>
              <span class="kv-value mono">${esc(health?.version || app.runtimeVersion || '—')} · ${esc(health?.dbDriver || '—')}</span>
            </div>
            <div class="kv-item">
              <span class="kv-label">Theme / Modules</span>
              <span class="kv-value mono">${esc(health?.activeTheme || '—')} · ${esc(modules)}</span>
            </div>
            <div class="kv-item">
              <span class="kv-label">Uptime / Installed</span>
              <span class="kv-value mono">${esc(health?.uptimeSeconds ?? 0)}s · installed=${esc(String(Boolean(health?.installed)))}</span>
            </div>
            <div class="kv-item">
              <span class="kv-label">Systemd Unit</span>
              <span class="kv-value mono">${esc(app.systemdUnit || '—')}</span>
            </div>
          </div>

          <div class="row" style="gap:8px;flex-wrap:wrap;margin-bottom:14px">
            <button type="button" class="btn btn-sm" id="fcms-health-btn">↻ ${esc(t('Kiểm tra /healthz', 'Probe /healthz'))}</button>
            <button type="button" class="btn btn-sm btn-primary" id="fcms-backup-btn">${esc(t('Sao lưu .tar.zst (SHA-256)', 'Backup .tar.zst (SHA-256)'))}</button>
            <button type="button" class="btn btn-sm" id="fcms-update-btn">${esc(t('Cập nhật & Migrate CSDL', 'Update & Run Migrations'))}</button>
            <a class="btn btn-sm" href="${esc(siteUrl)}/admin" target="_blank" rel="noopener noreferrer">${esc(t('Mở CMS Admin ↗', 'Open CMS Admin ↗'))}</a>
          </div>

          ${
            lastBackup
              ? `<div class="alert-ok" style="margin-bottom:12px;font-size:12px">
                  <strong>Backup OK:</strong> <span class="mono">${esc(lastBackup.filename)}</span> (${esc(lastBackup.sizeMb)} MB)<br/>
                  <span class="mono">SHA-256: ${esc(lastBackup.sha256)}</span>
                </div>`
              : ''
          }
          ${
            lastUpdate
              ? `<div class="${lastUpdate.healthy ? 'alert-ok' : 'alert-warn'}" style="margin-bottom:12px;font-size:12px">
                  <strong>Update &amp; Migrate:</strong> ${esc(lastUpdate.previousVersion)} → ${esc(lastUpdate.newVersion)} · restarted=${esc(String(lastUpdate.restarted))} · healthy=${esc(String(lastUpdate.healthy))}
                  <pre class="mono" style="margin-top:6px;white-space:pre-wrap;font-size:11px">${esc((lastUpdate.logs || []).join('\n'))}</pre>
                </div>`
              : ''
          }
        `;

        mount.querySelector('#fcms-health-btn')?.addEventListener('click', (e) => {
          withBusy(e.currentTarget, loadHealth);
        });
        mount.querySelector('#fcms-backup-btn')?.addEventListener('click', (e) => {
          withBusy(e.currentTarget, async () => {
            try {
              lastBackup = await api('POST', `/api/apps/${encodeURIComponent(app.id)}/cms/backup`, {}, { timeoutMs: 180000 });
              toast(`Đã sao lưu FerrousCMS: ${lastBackup.filename}`);
              if (onRefresh) await onRefresh();
              await loadHealth();
            } catch (err) {
              toast(err.message || 'Sao lưu FerrousCMS thất bại.', 'err');
            }
          });
        });
        mount.querySelector('#fcms-update-btn')?.addEventListener('click', (e) => {
          withBusy(e.currentTarget, async () => {
            try {
              lastUpdate = await api('POST', `/api/apps/${encodeURIComponent(app.id)}/cms/update`, {}, { timeoutMs: 120000 });
              toast(`Đã cập nhật & migrate FerrousCMS (${lastUpdate.newVersion}).`);
              if (onRefresh) await onRefresh();
              await loadHealth();
            } catch (err) {
              toast(err.message || 'Cập nhật FerrousCMS thất bại.', 'err');
            }
          });
        });
      }

      loadHealth();
    },
  });
}

function openSslManagerModal(app, container) {
  let activeTab = 'letsencrypt';
  let info = null;

  openModal(`Quản lý SSL / HTTPS: ${app.domain}`, '<div class="skel skel-lg" style="margin:12px 0"></div><div class="skel skel-row"></div>', {
    large: true,
    onMount(body) {
      async function refresh() {
        try {
          info = await api('GET', `/api/apps/${encodeURIComponent(app.id)}/ssl`);
          paint();
        } catch (err) {
          body.innerHTML = `<div class="alert-err">${esc(err.message || 'Không tải được trạng thái SSL.')}</div>`;
        }
      }

      function paint() {
        const cert = info.cert || {};
        const timer = info.renewalTimer || {};
        const dnsList = Array.isArray(info.dnsPreflight) ? info.dnsPreflight : [];
        const certStateLabel = {
          valid: 'Hợp lệ',
          expiring_soon: 'Sắp hết hạn',
          expired: 'Đã hết hạn',
          missing: 'Chưa cài',
        }[cert.status] || cert.status || 'missing';
        const certStateCls = cert.status === 'valid'
          ? 'st-ok'
          : (cert.status === 'expiring_soon' ? 'st-warn' : (cert.status === 'expired' ? 'st-err' : 'st-muted'));

        body.innerHTML = `
          <div id="ssl-feedback" class="${info.notice ? 'alert-warn' : ''}">${info.notice ? esc(info.notice) : ''}</div>

          <div class="kv-grid" style="margin-bottom:14px">
            <div class="kv-item">
              <span class="kv-label">Trạng thái HTTPS (${esc(info.webServerEngine || 'nginx')})</span>
              <span class="kv-value">
                <strong class="${info.sslEnabled ? 'st-ok' : 'st-muted'}">${info.sslEnabled ? 'HTTPS Đang bật' : 'Chỉ HTTP (80)'}</strong>
                ${info.sslEnabled ? ` · <span class="mono">${info.forceHttps ? 'Force 301' : 'HTTP+HTTPS'}</span>` : ''}
              </span>
            </div>
            <div class="kv-item">
              <span class="kv-label">Chứng chỉ X.509</span>
              <span class="kv-value">
                <strong class="${certStateCls}">${esc(certStateLabel)}</strong>
                ${cert.provider ? ` · ${esc(cert.provider)}` : ''}
              </span>
            </div>
            <div class="kv-item">
              <span class="kv-label">Hạn sử dụng</span>
              <span class="kv-value mono">
                ${cert.present && cert.notAfter ? `${esc(cert.notAfter.slice(0, 10))} (${esc(cert.daysRemaining ?? 0)} ngày)` : '—'}
              </span>
            </div>
            <div class="kv-item">
              <span class="kv-label">Tự động gia hạn (systemd)</span>
              <span class="kv-value mono">
                <span class="${timer.active ? 'st-ok' : 'st-muted'}">${timer.active ? 'Đang chạy' : 'Chưa bật'}</span>
                ${timer.nextRun ? ` · ${esc(timer.nextRun)}` : ''}
              </span>
            </div>
          </div>

          <div class="table-wrap" style="margin-bottom:14px">
            <table class="data-table">
              <thead><tr><th>Kiểm tra DNS Preflight</th><th>IP phân giải</th><th>Trạng thái ACME HTTP-01</th></tr></thead>
              <tbody>
                ${dnsList.map((d) => `
                  <tr>
                    <td class="mono"><strong>${esc(d.domain)}</strong></td>
                    <td class="mono">${d.ips && d.ips.length ? esc(d.ips.join(', ')) : '—'}</td>
                    <td>${d.resolved
                      ? '<span class="st-ok">Sẵn sàng cấp Let\'s Encrypt</span>'
                      : `<span class="st-err">${esc(d.warning || 'Chưa phân giải DNS')}</span>`}</td>
                  </tr>
                `).join('')}
              </tbody>
            </table>
          </div>

          ${cert.present ? `
            <div class="meta-line" style="margin-bottom:14px;flex-wrap:wrap">
              <span>Issuer: <strong class="mono">${esc(cert.issuer || '—')}</strong></span>
              <span>·</span>
              <span>SANs: <strong class="mono">${esc((cert.sanDomains && cert.sanDomains.length ? cert.sanDomains : [info.domain]).join(', '))}</strong></span>
              ${cert.sha256Fingerprint ? `<span>·</span><span class="mono" title="${esc(cert.sha256Fingerprint)}">SHA-256: ${esc(cert.sha256Fingerprint.slice(0, 26))}…</span>` : ''}
            </div>
          ` : ''}

          <div class="tabs" style="margin-bottom:14px">
            <button type="button" class="tab-btn ${activeTab === 'letsencrypt' ? 'active' : ''}" data-ssl-tab="letsencrypt">Let's Encrypt (Miễn phí)</button>
            <button type="button" class="tab-btn ${activeTab === 'custom' ? 'active' : ''}" data-ssl-tab="custom">Chứng chỉ PEM / Cloudflare</button>
            <button type="button" class="tab-btn ${activeTab === 'selfsigned' ? 'active' : ''}" data-ssl-tab="selfsigned">Self-Signed (OpenSSL)</button>
            <button type="button" class="tab-btn ${activeTab === 'manage' ? 'active' : ''}" data-ssl-tab="manage">Cài đặt &amp; Gỡ SSL</button>
          </div>

          ${activeTab === 'letsencrypt' ? `
            <form id="ssl-le-form">
              <div class="form-grid">
                <div class="field">
                  <label>Email thông báo ACME (tùy chọn)</label>
                  <input class="input" name="email" type="email" inputmode="email" autocapitalize="none" placeholder="admin@${esc(info.domain)}" />
                </div>
                <div class="field">
                  <label>Tên miền phụ / SAN bổ sung (phân cách dấu phẩy)</label>
                  <input class="input mono" name="aliases" value="${esc((info.aliases || []).join(', '))}" placeholder="www.${esc(info.domain)}" />
                </div>
              </div>
              <div class="row" style="margin:8px 0 12px;gap:14px;flex-wrap:wrap">
                <label class="checkbox-row">
                  <input type="checkbox" name="forceHttps" ${info.sslEnabled ? (info.forceHttps ? 'checked' : '') : 'checked'} />
                  <span>Ép chuyển hướng HTTP → HTTPS (301)</span>
                </label>
                <label class="checkbox-row">
                  <input type="checkbox" name="autoInstallCertbot" ${info.certbotInstalled ? '' : 'checked'} />
                  <span>Tự động cài Certbot (apt-get) nếu thiếu ${info.certbotInstalled ? '(đã cài)' : '(chưa cài)'}</span>
                </label>
                <label class="checkbox-row">
                  <input type="checkbox" name="forceRenewal" />
                  <span>Ép cấp lại ngay (--force-renewal)</span>
                </label>
                <label class="checkbox-row">
                  <input type="checkbox" name="skipDnsCheck" />
                  <span>Bỏ qua DNS Preflight nội bộ (dùng khi sau Cloudflare / Split-DNS)</span>
                </label>
              </div>
              <p class="page-desc" style="margin-bottom:12px">
                Tự động chuẩn bị vhost HTTP cổng 80, tự kiểm tra truy cập <code class="mono">${esc(info.acmeWebroot || '/www/acme')}/.well-known/acme-challenge/</code>, mở UFW 443/tcp, bật <code>ferrous-certbot-renew.timer</code> và tải lại ${esc(info.webServerEngine || 'nginx')}.
              </p>
              <div class="row" style="justify-content:flex-end">
                <button type="submit" class="btn btn-primary" id="ssl-le-submit">Cấp / Gia hạn Let's Encrypt</button>
              </div>
            </form>
          ` : ''}

          ${activeTab === 'custom' ? `
            <form id="ssl-custom-form">
              <div class="field">
                <div class="row" style="justify-content:space-between;margin-bottom:6px">
                  <label style="margin:0">Certificate / Fullchain PEM (<code>.pem</code> / <code>.crt</code>)</label>
                  <label class="btn btn-sm" style="cursor:pointer">Nạp từ tệp<input type="file" id="ssl-cert-file" accept=".pem,.crt,.cer,.txt" hidden /></label>
                </div>
                <textarea class="textarea mono" name="fullchainPem" id="ssl-cert-ta" style="min-height:110px" placeholder="-----BEGIN CERTIFICATE-----&#10;...&#10;-----END CERTIFICATE-----" required></textarea>
              </div>
              <div class="field">
                <div class="row" style="justify-content:space-between;margin-bottom:6px">
                  <label style="margin:0">Private Key PEM (<code>.key</code> / <code>.pem</code> — lưu quyền 0600, không ghi log)</label>
                  <label class="btn btn-sm" style="cursor:pointer">Nạp từ tệp<input type="file" id="ssl-key-file" accept=".key,.pem,.txt" hidden /></label>
                </div>
                <textarea class="textarea mono" name="privateKeyPem" id="ssl-key-ta" style="min-height:110px" placeholder="-----BEGIN PRIVATE KEY-----&#10;...&#10;-----END PRIVATE KEY-----" required></textarea>
              </div>
              <div class="row" style="justify-content:space-between;margin-top:10px">
                <label class="checkbox-row">
                  <input type="checkbox" name="forceHttps" checked />
                  <span>Ép chuyển hướng HTTP → HTTPS (301)</span>
                </label>
                <button type="submit" class="btn btn-primary" id="ssl-custom-submit">Kiểm tra khóa &amp; Cài chứng chỉ</button>
              </div>
            </form>
          ` : ''}

          ${activeTab === 'selfsigned' ? `
            <form id="ssl-self-form">
              <p class="page-desc" style="margin-bottom:12px">
                Tạo chứng chỉ X.509 v3 RSA-2048 SHA-256 kèm SANs trực tiếp bằng <code>openssl req</code>. Thích hợp cho môi trường nội bộ, kiểm thử hoặc <strong>Cloudflare SSL Mode = Full</strong>.
              </p>
              <div class="form-grid">
                <div class="field">
                  <label>Thời hạn hiệu lực</label>
                  <select class="select" name="validityDays">
                    <option value="365" selected>365 ngày (1 năm)</option>
                    <option value="730">730 ngày (2 năm)</option>
                    <option value="3650">3650 ngày (10 năm)</option>
                  </select>
                </div>
                <div class="field" style="display:flex;align-items:flex-end">
                  <label class="checkbox-row" style="margin-bottom:8px">
                    <input type="checkbox" name="forceHttps" />
                    <span>Ép chuyển hướng HTTP → HTTPS (301)</span>
                  </label>
                </div>
              </div>
              <div class="row" style="justify-content:flex-end;margin-top:12px">
                <button type="submit" class="btn btn-primary" id="ssl-self-submit">Tạo &amp; Áp dụng Self-Signed SSL</button>
              </div>
            </form>
          ` : ''}

          ${activeTab === 'manage' ? `
            <div class="row" style="justify-content:space-between;padding:10px 0;border-bottom:1px solid var(--border)">
              <div>
                <strong>Ép chuyển hướng HTTPS (HTTP 301)</strong>
                <div class="meta-line">Tự động chuyển mọi truy cập cổng 80 sang HTTPS (trừ đường dẫn ACME challenge).</div>
              </div>
              <button type="button" class="btn btn-sm" id="ssl-toggle-force" ${info.sslEnabled ? '' : 'disabled'}>
                ${info.forceHttps ? 'Tắt Force HTTPS' : 'Bật Force HTTPS (301)'}
              </button>
            </div>
            <div class="row" style="justify-content:space-between;padding:10px 0;border-bottom:1px solid var(--border)">
              <div>
                <strong>Bộ hẹn giờ gia hạn tự động (systemd)</strong>
                <div class="meta-line">Cài đặt <code>ferrous-certbot-renew.timer</code> chạy 2 lần/ngày (00:00 &amp; 12:00) kèm reload hook.</div>
              </div>
              <div class="row">
                <button type="button" class="btn btn-sm" id="ssl-enable-timer">Bật Auto-Renew Timer</button>
                <button type="button" class="btn btn-sm" id="ssl-bg-renew" ${info.certbotInstalled ? '' : 'disabled'}>Gia hạn nền (Job)</button>
              </div>
            </div>
            <div class="row" style="justify-content:space-between;padding:10px 0">
              <div>
                <strong>Tắt HTTPS / Gỡ chứng chỉ</strong>
                <div class="meta-line">Đưa vhost về chỉ phục vụ HTTP (cổng 80) và kiểm chứng cấu hình trước khi tải lại.</div>
              </div>
              <div class="row">
                <button type="button" class="btn btn-sm" id="ssl-disable-only" ${info.sslEnabled ? '' : 'disabled'}>Tắt HTTPS (giữ tệp)</button>
                <button type="button" class="btn btn-sm btn-danger" id="ssl-disable-del" ${info.sslEnabled || cert.present ? '' : 'disabled'}>Tắt &amp; Xóa chứng chỉ</button>
              </div>
            </div>
          ` : ''}
        `;

        const showErr = (msg) => {
          const fb = body.querySelector('#ssl-feedback');
          if (fb) {
            fb.className = 'alert-err';
            fb.textContent = msg;
          }
          toast(msg, 'err');
        };
        const showOk = (msg) => {
          const fb = body.querySelector('#ssl-feedback');
          if (fb) {
            fb.className = '';
            fb.textContent = '';
          }
          toast(msg);
        };

        body.querySelectorAll('[data-ssl-tab]').forEach((b) => {
          b.addEventListener('click', () => {
            activeTab = b.dataset.sslTab;
            paint();
          });
        });

        body.querySelector('#ssl-cert-file')?.addEventListener('change', (ev) => {
          const f = ev.target.files?.[0];
          if (!f) return;
          const reader = new FileReader();
          reader.onload = () => {
            const ta = body.querySelector('#ssl-cert-ta');
            if (ta) ta.value = String(reader.result || '');
          };
          reader.readAsText(f);
          ev.target.value = '';
        });
        body.querySelector('#ssl-key-file')?.addEventListener('change', (ev) => {
          const f = ev.target.files?.[0];
          if (!f) return;
          const reader = new FileReader();
          reader.onload = () => {
            const ta = body.querySelector('#ssl-key-ta');
            if (ta) ta.value = String(reader.result || '');
          };
          reader.readAsText(f);
          ev.target.value = '';
        });

        body.querySelector('#ssl-le-form')?.addEventListener('submit', async (e) => {
          e.preventDefault();
          const btn = body.querySelector('#ssl-le-submit');
          await withBusy(btn, async () => {
            const fd = new FormData(e.target);
            const aliases = String(fd.get('aliases') || '')
              .split(',')
              .map((s) => normalizeDomainInput(s))
              .filter(Boolean);
            try {
              info = await api('POST', `/api/apps/${encodeURIComponent(app.id)}/ssl/letsencrypt`, {
                email: String(fd.get('email') || '').trim() || undefined,
                aliases,
                forceHttps: fd.get('forceHttps') === 'on',
                autoInstallCertbot: fd.get('autoInstallCertbot') === 'on',
                forceRenewal: fd.get('forceRenewal') === 'on',
                skipDnsCheck: fd.get('skipDnsCheck') === 'on',
              }, { timeoutMs: 210000, keepAlive: true });
              toast(info.notice || `Đã cấp & kích hoạt SSL Let's Encrypt thật cho ${info.domain}.`);
              paint();
              await renderApps(container);
            } catch (err) {
              showErr(err.message || 'Cấp SSL Let\'s Encrypt thất bại.');
            }
          });
        });

        body.querySelector('#ssl-custom-form')?.addEventListener('submit', async (e) => {
          e.preventDefault();
          const btn = body.querySelector('#ssl-custom-submit');
          await withBusy(btn, async () => {
            const fd = new FormData(e.target);
            try {
              info = await api('POST', `/api/apps/${encodeURIComponent(app.id)}/ssl/custom`, {
                fullchainPem: String(fd.get('fullchainPem') || ''),
                privateKeyPem: String(fd.get('privateKeyPem') || ''),
                forceHttps: fd.get('forceHttps') === 'on',
              }, { timeoutMs: 60000, keepAlive: true });
              showOk(`Đã xác minh khớp cặp khóa & cài chứng chỉ SSL cho ${info.domain}.`);
              paint();
              await renderApps(container);
            } catch (err) {
              showErr(err.message || 'Cài chứng chỉ PEM thất bại.');
            }
          });
        });

        body.querySelector('#ssl-self-form')?.addEventListener('submit', async (e) => {
          e.preventDefault();
          const btn = body.querySelector('#ssl-self-submit');
          await withBusy(btn, async () => {
            const fd = new FormData(e.target);
            try {
              info = await api('POST', `/api/apps/${encodeURIComponent(app.id)}/ssl/self-signed`, {
                validityDays: Number(fd.get('validityDays') || 365),
                forceHttps: fd.get('forceHttps') === 'on',
              }, { timeoutMs: 60000, keepAlive: true });
              showOk(`Đã tạo & áp dụng chứng chỉ Self-Signed cho ${info.domain}.`);
              paint();
              await renderApps(container);
            } catch (err) {
              showErr(err.message || 'Tạo chứng chỉ Self-Signed thất bại.');
            }
          });
        });

        body.querySelector('#ssl-toggle-force')?.addEventListener('click', (e) => withBusy(e.currentTarget, async () => {
          try {
            info = await api('PUT', `/api/apps/${encodeURIComponent(app.id)}/ssl/settings`, {
              forceHttps: !info.forceHttps,
            });
            showOk(info.forceHttps ? 'Đã bật chuyển hướng HTTPS (301).' : 'Đã tắt ép chuyển hướng HTTPS.');
            paint();
            await renderApps(container);
          } catch (err) { showErr(err.message); }
        }));

        body.querySelector('#ssl-enable-timer')?.addEventListener('click', (e) => withBusy(e.currentTarget, async () => {
          try {
            info = await api('PUT', `/api/apps/${encodeURIComponent(app.id)}/ssl/settings`, {
              enableAutoRenew: true,
            });
            showOk('Đã kích hoạt ferrous-certbot-renew.timer tự động gia hạn 2 lần/ngày.');
            paint();
          } catch (err) { showErr(err.message); }
        }));

        body.querySelector('#ssl-bg-renew')?.addEventListener('click', (e) => withBusy(e.currentTarget, async () => {
          try {
            const job = await api('POST', `/api/jobs/apps/${encodeURIComponent(app.id)}/renew-ssl`, {});
            closeModal({ force: true });
            toast(`Đã xếp hàng tác vụ ${job.title}`);
            openJobDrawer(job.id);
          } catch (err) { showErr(err.message); }
        }));

        body.querySelector('#ssl-disable-only')?.addEventListener('click', (e) => withBusy(e.currentTarget, async () => {
          try {
            info = await api('DELETE', `/api/apps/${encodeURIComponent(app.id)}/ssl?deleteFiles=false`);
            showOk(`Đã tắt HTTPS trên vhost ${info.domain} (tệp chứng chỉ vẫn được giữ lại).`);
            paint();
            await renderApps(container);
          } catch (err) { showErr(err.message); }
        }));

        body.querySelector('#ssl-disable-del')?.addEventListener('click', () => {
          confirmAction('Tắt HTTPS & Xóa chứng chỉ', `Xác nhận tắt HTTPS và xóa tệp fullchain.pem / privkey.pem của ${app.domain}?`, async () => {
            try {
              info = await api('DELETE', `/api/apps/${encodeURIComponent(app.id)}/ssl?deleteFiles=true`);
              showOk(`Đã tắt HTTPS và xóa chứng chỉ của ${app.domain}.`);
              paint();
              await renderApps(container);
            } catch (err) { showErr(err.message); }
          });
        });
      }

      refresh();
    },
  });
}

function openVhostLogsModal(app, container) {
  let activeTab = 'vhost';
  let vhostData = null;
  let savedVhostContent = '';
  let logKind = 'error';
  let logLines = 150;
  let logData = null;
  let tabSeq = 0;

  openModal(`Vhost & Nhật ký: ${app.domain}`, '<div class="skel skel-lg" style="margin:12px 0"></div><div class="skel skel-row"></div>', {
    large: true,
    onMount(body) {
      async function loadVhost() {
        vhostData = await api('GET', `/api/apps/${encodeURIComponent(app.id)}/vhost`, undefined, { noCache: true });
        savedVhostContent = String(vhostData?.content || '');
        body.dataset.dirty = '';
      }

      async function loadLogs() {
        logData = await api(
          'GET',
          `/api/apps/${encodeURIComponent(app.id)}/logs?kind=${encodeURIComponent(logKind)}&lines=${logLines}`,
          undefined,
          { noCache: true },
        );
      }

      async function initLoad() {
        try {
          await loadVhost();
          paint();
        } catch (err) {
          body.innerHTML = `<div class="alert-err">${esc(err.message || 'Không tải được cấu hình Vhost.')}</div>`;
        }
      }

      function paint() {
        body.innerHTML = `
          <div id="vh-feedback"></div>
          <div class="tabs" style="margin-bottom:14px">
            <button type="button" class="tab-btn ${activeTab === 'vhost' ? 'active' : ''}" data-vh-tab="vhost">Cấu hình Vhost trực tiếp</button>
            <button type="button" class="tab-btn ${activeTab === 'logs' ? 'active' : ''}" data-vh-tab="logs">Nhật ký Website (Error / Access / Journal)</button>
          </div>

          ${activeTab === 'vhost' ? `
            <div class="meta-line" style="margin-bottom:10px;flex-wrap:wrap">
              <span>Engine: <strong class="mono">${esc(vhostData?.engine || 'nginx')}</strong></span>
              <span>·</span>
              <span>Tệp: <strong class="mono">${esc(vhostData?.configPath || '')}</strong></span>
              <span>·</span>
              <span class="${vhostData?.exists ? 'badge badge-ok' : 'badge badge-warn'}">${vhostData?.exists ? 'Đang có trên đĩa' : 'Chưa ghi trên đĩa'}</span>
              <span id="vh-dirty-badge" class="st-warn mono" style="display:none">● ${esc(t('Chưa lưu', 'Unsaved'))}</span>
            </div>
            <p class="page-desc" style="margin-bottom:10px">
              Khi lưu, hệ thống sẽ sao lưu snapshot tệp cũ, ghi atomic, chạy kiểm tra cú pháp thật (<span class="mono">nginx -t</span> / <span class="mono">ferrousx-bin --check-config</span>), tự động khôi phục nếu sai cú pháp và reload dịch vụ.
            </p>
            <div class="field">
              <textarea class="textarea mono" id="vh-editor" style="min-height:340px;font-size:12px;line-height:1.5" spellcheck="false">${esc(vhostData?.content || '')}</textarea>
            </div>
            <div class="row" style="justify-content:flex-end;margin-top:12px">
              <button type="button" class="btn" id="vh-reload-btn">Đọc lại từ đĩa</button>
              <button type="button" class="btn btn-primary" id="vh-save-btn">Kiểm tra cú pháp &amp; Áp dụng (Reload)</button>
            </div>
          ` : `
            <div class="row-between" style="margin-bottom:10px;gap:10px;flex-wrap:wrap">
              <div class="row" style="gap:8px;flex-wrap:wrap">
                <select class="select" id="vh-log-kind" style="width:auto">
                  <option value="error" ${logKind === 'error' ? 'selected' : ''}>Nginx Error Log</option>
                  <option value="access" ${logKind === 'access' ? 'selected' : ''}>Nginx Access Log</option>
                  <option value="journal" ${logKind === 'journal' ? 'selected' : ''}>Systemd Journal (App / PHP-FPM)</option>
                </select>
                <select class="select" id="vh-log-lines" style="width:auto">
                  <option value="50" ${logLines === 50 ? 'selected' : ''}>50 dòng cuối</option>
                  <option value="150" ${logLines === 150 ? 'selected' : ''}>150 dòng cuối</option>
                  <option value="300" ${logLines === 300 ? 'selected' : ''}>300 dòng cuối</option>
                </select>
              </div>
              <div class="row" style="gap:8px">
                <button type="button" class="btn btn-sm" id="vh-log-refresh">Làm mới</button>
                ${logKind !== 'journal' ? '<button type="button" class="btn btn-sm btn-danger" id="vh-log-clear">Làm trống log</button>' : ''}
              </div>
            </div>
            <div class="meta-line" style="margin-bottom:10px;flex-wrap:wrap">
              <span>Nguồn: <strong class="mono">${esc(logData?.sourcePath || '—')}</strong></span>
              <span>·</span>
              <span>Dung lượng: <strong class="mono">${esc(fmtBytes(logData?.sizeBytes || 0))}</strong></span>
              ${logData?.isSharedLog ? '<span>·</span><span class="status-warn">Log dùng chung của hệ thống</span>' : ''}
            </div>
            <pre class="terminal-box" id="vh-log-output" style="min-height:320px;max-height:460px;white-space:pre-wrap">${esc(logData?.content || 'Đang tải nhật ký…')}</pre>
          `}
        `;

        const fb = body.querySelector('#vh-feedback');
        const showMsg = (msg, err = false) => {
          if (fb) fb.innerHTML = `<div class="${err ? 'alert-err' : 'alert-ok'}" style="margin-bottom:12px;white-space:pre-wrap">${esc(msg)}</div>`;
          toast(msg, err ? 'err' : 'ok');
        };

        const editorEl = body.querySelector('#vh-editor');
        const dirtyBadge = body.querySelector('#vh-dirty-badge');
        editorEl?.addEventListener('input', () => {
          const dirty = editorEl.value !== savedVhostContent;
          body.dataset.dirty = dirty ? '1' : '';
          if (dirtyBadge) dirtyBadge.style.display = dirty ? 'inline' : 'none';
        });

        body.querySelectorAll('[data-vh-tab]').forEach((b) => {
          b.addEventListener('click', async () => {
            const nextTab = b.dataset.vhTab;
            if (nextTab === activeTab) return;
            if (activeTab === 'vhost' && editorEl) {
              vhostData = { ...(vhostData || {}), content: editorEl.value };
            }
            activeTab = nextTab;
            const mySeq = ++tabSeq;
            if (activeTab === 'logs' && !logData) {
              paint();
              try {
                await loadLogs();
                if (mySeq === tabSeq && activeTab === 'logs') paint();
              } catch (err) {
                if (mySeq === tabSeq) showMsg(err.message || 'Không tải được nhật ký.', true);
              }
            } else {
              paint();
              if (activeTab === 'vhost') {
                const ed = body.querySelector('#vh-editor');
                const db = body.querySelector('#vh-dirty-badge');
                const dirty = Boolean(ed && ed.value !== savedVhostContent);
                body.dataset.dirty = dirty ? '1' : '';
                if (db) db.style.display = dirty ? 'inline' : 'none';
              }
            }
          });
        });

        body.querySelector('#vh-reload-btn')?.addEventListener('click', (e) => withBusy(e.currentTarget, async () => {
          try {
            await loadVhost();
            paint();
            toast('Đã tải lại cấu hình Vhost từ đĩa.');
          } catch (err) {
            showMsg(err.message, true);
          }
        }));

        body.querySelector('#vh-save-btn')?.addEventListener('click', (e) => withBusy(e.currentTarget, async () => {
          const content = body.querySelector('#vh-editor')?.value || '';
          try {
            const res = await api('PUT', `/api/apps/${encodeURIComponent(app.id)}/vhost`, { content });
            vhostData = { ...(vhostData || {}), exists: true, content, configPath: res.configPath };
            savedVhostContent = content;
            body.dataset.dirty = '';
            if (dirtyBadge) dirtyBadge.style.display = 'none';
            showMsg(`Đã kiểm tra cú pháp & reload ${res.engine} thành công (${res.configPath}).`);
            await renderApps(container);
          } catch (err) {
            showMsg(err.message || 'Lưu cấu hình Vhost thất bại.', true);
          }
        }));

        body.querySelector('#vh-log-kind')?.addEventListener('change', async (e) => {
          logKind = e.target.value;
          const mySeq = ++tabSeq;
          try {
            await loadLogs();
            if (mySeq === tabSeq && activeTab === 'logs') paint();
          } catch (err) {
            if (mySeq === tabSeq) showMsg(err.message, true);
          }
        });

        body.querySelector('#vh-log-lines')?.addEventListener('change', async (e) => {
          logLines = Number(e.target.value || 150);
          const mySeq = ++tabSeq;
          try {
            await loadLogs();
            if (mySeq === tabSeq && activeTab === 'logs') paint();
          } catch (err) {
            if (mySeq === tabSeq) showMsg(err.message, true);
          }
        });

        body.querySelector('#vh-log-refresh')?.addEventListener('click', (e) => withBusy(e.currentTarget, async () => {
          const mySeq = ++tabSeq;
          try {
            await loadLogs();
            if (mySeq === tabSeq && activeTab === 'logs') paint();
          } catch (err) {
            if (mySeq === tabSeq) showMsg(err.message, true);
          }
        }));

        body.querySelector('#vh-log-clear')?.addEventListener('click', (e) => {
          const btn = e.currentTarget;
          confirmAction(
            'Làm trống tệp nhật ký',
            `Xác nhận làm trống tệp nhật ký ${logData?.sourcePath || logKind} (0 byte)?`,
            () => withBusy(btn, async () => {
              try {
                logData = await api(
                  'DELETE',
                  `/api/apps/${encodeURIComponent(app.id)}/logs?kind=${encodeURIComponent(logKind)}`,
                );
                paint();
                toast('Đã làm trống tệp nhật ký.');
              } catch (err) {
                showMsg(err.message, true);
              }
            }),
          );
        });
      }

      initLoad();
    },
  });
}

function openSiteSettingsModal(app, container) {
  const hotlink = app.hotlinkProtection || {
    enabled: false,
    protectedExtensions: 'jpg,jpeg,png,gif,webp,mp4',
    allowedDomains: [],
    blockEmptyReferer: false,
  };
  const redirectsText = (app.redirects || [])
    .filter((r) => r.enabled !== false)
    .map((r) => `${r.sourcePath || r.source_path} -> ${r.targetUrl || r.target_url} ${r.type || r.statusCode || r.status_code || '301'}`)
    .join('\n');
  const firstAuth = (app.directoryAuth || app.directoryPrivacy || [])[0] || null;

  openModal(`Cài đặt nâng cao: ${app.domain}`, `
    <form id="site-settings-form">
      <div class="row" style="margin-bottom:12px">
        <label class="checkbox-row"><input type="checkbox" name="sslEnabled" ${app.sslEnabled ? 'checked' : ''} /><span>Bật HTTPS / SSL</span></label>
        <label class="checkbox-row"><input type="checkbox" name="forceHttps" ${app.forceHttps ? 'checked' : ''} /><span>Ép chuyển hướng HTTPS (301)</span></label>
        <label class="checkbox-row"><input type="checkbox" name="websocketEnabled" ${app.websocketEnabled !== false ? 'checked' : ''} /><span>Bật WebSocket Proxy</span></label>
        <label class="checkbox-row"><input type="checkbox" name="http3Quic" ${app.http3Quic ? 'checked' : ''} /><span>Bật HTTP/3 QUIC (chỉ khi engine hỗ trợ)</span></label>
      </div>
      <div class="form-grid">
        <div class="field">
          <label>Rate Limit theo IP (req/giây, 0 = tắt)</label>
          <input class="input mono" name="rateLimitRps" type="number" min="0" max="10000" value="${esc(app.rateLimitRps || 0)}" />
        </div>
        <div class="field">
          <label>Chống Hotlink — Tên miền cho phép (phân cách bằng dấu phẩy)</label>
          <input class="input mono" name="hotlinkDomains" value="${esc((hotlink.allowedDomains || []).join(', '))}" placeholder="example.com, cdn.example.com" />
        </div>
        <div class="field">
          <label>Phần mở rộng bảo vệ Hotlink</label>
          <input class="input mono" name="hotlinkExtensions" value="${esc(hotlink.protectedExtensions || 'jpg,jpeg,png,gif,webp,mp4')}" placeholder="jpg,jpeg,png,gif,webp,mp4" />
        </div>
      </div>
      <div class="row" style="margin-bottom:12px">
        <label class="checkbox-row"><input type="checkbox" name="hotlinkEnabled" ${hotlink.enabled ? 'checked' : ''} /><span>Bật chống Hotlink ảnh/video</span></label>
        <label class="checkbox-row"><input type="checkbox" name="hotlinkBlockEmpty" ${hotlink.blockEmptyReferer ? 'checked' : ''} /><span>Chặn truy cập không có Referer</span></label>
      </div>
      <div class="field">
        <label>Chuyển hướng URL (mỗi dòng: <code>/old-path -> https://example.com/new 301</code>)</label>
        <textarea class="textarea" name="redirects" style="min-height:80px" placeholder="/blog -> https://blog.example.com 301">${esc(redirectsText)}</textarea>
      </div>
      <hr class="divider" />
      <div class="meta-line" style="margin-bottom:8px"><strong>Khóa thư mục bằng HTTP Basic Auth (.htpasswd $apr1$)</strong></div>
      <div class="form-grid">
        <div class="field">
          <label>Đường dẫn bảo vệ (để trống để tắt)</label>
          <input class="input mono" name="authPath" value="${esc(firstAuth?.path || '')}" placeholder="/admin" />
        </div>
        <div class="field">
          <label>Nhãn / Realm</label>
          <input class="input" name="authLabel" value="${esc(firstAuth?.label || firstAuth?.realm || 'Protected Area')}" />
        </div>
        <div class="field">
          <label>Tài khoản</label>
          <input class="input mono" name="authUser" value="${esc(firstAuth?.username || '')}" placeholder="admin" />
        </div>
        <div class="field">
          <label>Mật khẩu mới (để trống để giữ hash cũ)</label>
          <input class="input" name="authPass" type="password" placeholder="••••••••" />
        </div>
      </div>
      <div class="row" style="justify-content:flex-end;margin-top:14px">
        <button type="submit" class="btn btn-primary" id="ss-submit-btn">Lưu &amp; Áp dụng cấu hình</button>
      </div>
    </form>
  `, {
    large: true,
    onMount(body) {
      body.querySelector('#site-settings-form')?.addEventListener('submit', async (e) => {
        e.preventDefault();
        const sub = body.querySelector('#ss-submit-btn');
        await withBusy(sub, async () => {
          const fd = new FormData(e.target);
          const redirects = String(fd.get('redirects') || '')
            .split('\n')
            .map((l) => l.trim())
            .filter(Boolean)
            .map((line, idx) => {
              const parts = line.split('->').map((s) => s.trim());
              const src = parts[0] || '/';
              const rhs = (parts[1] || '').split(/\s+/);
              const targetUrl = rhs[0] || '/';
              const redirectType = rhs[1] === '302' ? '302' : '301';
              return { id: `redir-${idx + 1}`, sourcePath: src, targetUrl, type: redirectType, keepQuery: true, enabled: true };
            });

          const authPath = String(fd.get('authPath') || '').trim();
          const authUser = String(fd.get('authUser') || '').trim();
          const authPass = String(fd.get('authPass') || '');
          const directoryAuth = authPath && authUser
            ? [{
                id: firstAuth?.id || 'dir-auth-1',
                path: authPath,
                label: String(fd.get('authLabel') || 'Protected Area').trim() || 'Protected Area',
                username: authUser,
                enabled: true,
                ...(authPass ? { password: authPass } : {}),
              }]
            : [];

          const hotlinkDomains = String(fd.get('hotlinkDomains') || '')
            .split(',')
            .map((s) => normalizeDomainInput(s))
            .filter(Boolean);

          try {
            await api('PUT', `/api/apps/${encodeURIComponent(app.id)}/site-settings`, {
              sslEnabled: fd.get('sslEnabled') === 'on',
              forceHttps: fd.get('forceHttps') === 'on',
              http3Quic: fd.get('http3Quic') === 'on',
              websocketEnabled: fd.get('websocketEnabled') === 'on',
              rateLimitRps: Number(fd.get('rateLimitRps') || 0),
              redirects,
              hotlinkProtection: {
                enabled: fd.get('hotlinkEnabled') === 'on',
                protectedExtensions: String(fd.get('hotlinkExtensions') || 'jpg,jpeg,png,gif,webp,mp4').trim() || 'jpg,jpeg,png,gif,webp,mp4',
                allowedDomains: hotlinkDomains,
                blockEmptyReferer: fd.get('hotlinkBlockEmpty') === 'on',
              },
              directoryAuth,
            });
            closeModal({ force: true });
            toast(`Đã cập nhật & kiểm chứng cấu hình vhost cho ${app.domain}.`);
            await renderApps(container);
          } catch (err) {
            toast(err.message, 'err');
          }
        });
      });
    },
  });
}

function openZeroNodeModal(app, onRefresh) {
  const isStaticPhp = isStaticOrPhpFramework(app.framework);
  openModal(
    t(`⚡ Zero-Node Build & Runtime: ${app.domain}`, `⚡ Zero-Node Build & Runtime: ${app.domain}`),
    `<div id="zn-modal-root"><div class="empty-state">${esc(t('Đang quét mã nguồn và toolchain Zero-Node trên máy chủ…', 'Inspecting deployed source code and Zero-Node toolchain…'))}</div></div>`,
    {
      large: true,
      onMount(body) {
        const root = body.querySelector('#zn-modal-root');
        let lastLogs = [];

        function renderReport(report, currentApp = app) {
          if (!root) return;
          const scripts = Array.isArray(report.packageScripts) ? report.packageScripts : [];
          const notes = Array.isArray(report.notes) ? report.notes : [];
          const bunBadge = report.bunInstalled
            ? `<span class="badge badge-ok" title="${esc(report.bunPath || '')}">Bun ✓</span>`
            : `<span class="badge badge-warn">Bun ✕</span>`;
          const twBadge = report.tailwindInstalled
            ? `<span class="badge badge-ok">Tailwind Oxide ✓</span>`
            : `<span class="badge badge-muted">Tailwind Oxide —</span>`;
          const denoBadge = report.denoInstalled
            ? `<span class="badge badge-ok">Deno 2 ✓</span>`
            : `<span class="badge badge-muted">Deno 2 —</span>`;
          const shimBadge = report.shimsActive
            ? `<span class="badge badge-ok" title="${esc(report.shimDir || '')}">Shims (node/npm/npx/pnpm/yarn/bunx) ✓</span>`
            : `<span class="badge badge-warn" title="${esc(report.shimDir || '')}">Shims (node/npm/pnpm/yarn) ✕</span>`;
          const readyBadge = report.zeroNodeReady
            ? `<span class="badge badge-ok">${esc(t('Zero-Node Sẵn sàng', 'Zero-Node Ready'))}</span>`
            : `<span class="badge badge-warn">${esc(t('Thiếu Toolchain — có thể tự cài khi build', 'Missing Toolchain — auto-installable'))}</span>`;

          const detectedBadges = [
            report.hasPackageJson ? '<span class="badge badge-ok">package.json</span>' : '',
            report.hasDenoJson ? '<span class="badge badge-ok">deno.json</span>' : '',
            report.hasTailwindInput ? '<span class="badge badge-ok">Tailwind CSS</span>' : '',
            report.hasRawTsEntry ? '<span class="badge badge-ok">Raw TS/JSX</span>' : '',
          ].filter(Boolean).join(' ') || `<span class="badge badge-muted">${esc(t('Chưa thấy file nguồn JS/TS/CSS', 'No JS/TS/CSS entry detected yet'))}</span>`;

          root.innerHTML = `
            <div class="surface-subtle" style="padding:12px 14px;margin-bottom:12px">
              <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:8px;margin-bottom:8px">
                <div>
                  <strong>${esc(t('Trạng thái Toolchain Zero-Node (không cần Node.js)', 'Zero-Node Toolchain Status (No Node.js required)'))}</strong>
                  <div class="meta-line" style="margin-top:2px">
                    <span>Stack: <strong>${esc(report.detectedStack || currentApp.framework)}</strong></span>
                    <span>·</span>
                    <span>${esc(t('Thư mục nguồn', 'Source'))}: <code class="mono">${esc(report.sourceDir || currentApp.workingDir)}</code></span>
                  </div>
                </div>
                <div>${readyBadge}</div>
              </div>
              <div class="row" style="flex-wrap:wrap;gap:6px;margin-bottom:8px">
                ${bunBadge}
                ${twBadge}
                ${denoBadge}
                ${shimBadge}
              </div>
              <div class="meta-line" style="flex-wrap:wrap;gap:6px">
                <span>${esc(t('Web Root thực tế', 'Effective Web Root'))}: <code class="mono">${esc(report.effectiveDocRoot || currentApp.workingDir)}</code></span>
                ${report.systemdUnit ? `<span>·</span><span>Systemd: <code class="mono">${esc(report.systemdUnit)}</code></span>` : ''}
              </div>
              <div class="row" style="flex-wrap:wrap;gap:6px;margin-top:8px">
                ${detectedBadges}
              </div>
              ${scripts.length ? `
                <div style="margin-top:8px">
                  <div class="muted" style="font-size:12px;margin-bottom:4px">${esc(t('Scripts trong package.json (bấm để chọn làm lệnh build):', 'Detected package.json scripts (click to use as build command):'))}</div>
                  <div class="row" style="flex-wrap:wrap;gap:5px">
                    ${scripts.map((s) => `<button type="button" class="btn btn-sm mono" data-zn-script="${esc(s)}">bun run ${esc(s)}</button>`).join('')}
                  </div>
                </div>
              ` : ''}
              <div class="meta-line" style="margin-top:8px;flex-wrap:wrap;gap:8px">
                <span>${esc(t('Build hiện hành', 'Effective Build'))}: <code class="mono">${esc(report.effectiveBuildCommand || 'auto')}</code></span>
                <span>·</span>
                <span>${esc(t('Start hiện hành', 'Effective Start'))}: <code class="mono">${esc(report.effectiveStartCommand || 'static / vhost')}</code></span>
              </div>
              ${notes.length ? `
                <ul style="margin:8px 0 0 18px;padding:0;font-size:12px;color:var(--text-secondary)">
                  ${notes.map((n) => `<li>${esc(n)}</li>`).join('')}
                </ul>
              ` : ''}
            </div>

            <form id="zn-build-form">
              <div id="zn-err"></div>
              <div class="form-grid">
                <div class="field">
                  <label>${esc(t('Lệnh Build tùy chỉnh (để trống = tự nhận, chấp nhận npm/pnpm/yarn/bun/tailwindcss)', 'Custom Build Command (blank = auto-detect; accepts npm/pnpm/yarn/bun/tailwindcss)'))}</label>
                  <input class="input mono" id="zn-build-script" name="buildScript" value="${esc(report.configuredBuildScript || currentApp.buildScript || '')}" placeholder="npm run build / bun run build / tailwindcss -i src/input.css -o dist/output.css --minify" />
                </div>
                <div class="field">
                  <label>${esc(t('Thư mục dự án con (Monorepo Subdir — ví dụ: frontend, apps/web)', 'Project Subdirectory (Monorepo — e.g. frontend, apps/web)'))}</label>
                  <input class="input mono" id="zn-run-subdir" name="runSubDir" value="${esc(currentApp.runSubDir || '')}" placeholder="(để trống = thư mục gốc website)" />
                </div>
                ${!isStaticPhp ? `
                  <div class="field" style="grid-column:1 / -1">
                    <label>${esc(t('Lệnh khởi chạy SSR/API (tự dịch node/npm/pnpm/yarn/tsx → Bun)', 'SSR/API Start Command (auto-translates node/npm/pnpm/yarn/tsx → Bun)'))}</label>
                    <input class="input mono" id="zn-exec-cmd" name="execCommand" value="${esc(currentApp.execCommand || '')}" placeholder="${esc(report.effectiveStartCommand || 'bun run start')}" />
                  </div>
                ` : ''}
              </div>
              <div class="row" style="justify-content:space-between;flex-wrap:wrap;gap:10px;margin-top:10px">
                <label class="checkbox-row">
                  <input type="checkbox" name="autoInstallToolchain" id="zn-auto-install" ${report.zeroNodeReady ? '' : 'checked'} />
                  <span>${esc(t('Tự động cài Bun + Tailwind Oxide + Shims nếu máy chủ chưa có', 'Auto-install Bun + Tailwind Oxide + Shims if missing'))}</span>
                </label>
                <div class="row" style="gap:8px">
                  <button type="button" class="btn" id="zn-refresh-btn">↻ ${esc(t('Quét lại mã nguồn', 'Re-scan Source'))}</button>
                  <button type="submit" class="btn btn-primary" id="zn-run-btn">⚡ ${esc(t('Build & Đồng bộ Zero-Node', 'Zero-Node Build & Sync'))}</button>
                </div>
              </div>
            </form>

            <div style="margin-top:12px">
              <div class="muted" style="font-size:12px;margin-bottom:4px">${esc(t('Nhật ký Build & Đồng bộ Runtime', 'Build & Runtime Sync Logs'))}</div>
              <pre id="zn-log-pre" class="code-box mono" style="max-height:240px;overflow:auto;white-space:pre-wrap;margin:0">${esc(lastLogs.length ? lastLogs.join('\n') : t('Chưa chạy build trong phiên này. Nhấn "Build & Đồng bộ Zero-Node" sau khi upload hoặc sửa mã nguồn.', 'No build run in this session yet. Click "Zero-Node Build & Sync" after uploading or editing source files.'))}</pre>
            </div>
          `;

          root.querySelectorAll('[data-zn-script]').forEach((chip) => {
            chip.addEventListener('click', () => {
              const inp = root.querySelector('#zn-build-script');
              if (inp) {
                inp.value = `bun run ${chip.dataset.znScript}`;
                inp.focus();
              }
            });
          });

          root.querySelector('#zn-refresh-btn')?.addEventListener('click', (ev) => {
            withBusy(ev.currentTarget, () => loadReport());
          });

          root.querySelector('#zn-build-form')?.addEventListener('submit', async (ev) => {
            ev.preventDefault();
            const runBtn = root.querySelector('#zn-run-btn');
            const errEl = root.querySelector('#zn-err');
            const logPre = root.querySelector('#zn-log-pre');
            if (errEl) {
              errEl.className = '';
              errEl.textContent = '';
            }
            if (logPre) {
              logPre.textContent = t(
                'Đang cài gói (bun install), biên dịch mã nguồn (Bun / Tailwind Oxide) và đồng bộ vhost / systemd…',
                'Installing dependencies (bun install), building source (Bun / Tailwind Oxide), and syncing vhost / systemd…',
              );
            }
            await withBusy(runBtn, async () => {
              const fd = new FormData(ev.target);
              try {
                const payload = {
                  buildScript: String(fd.get('buildScript') || '').trim(),
                  runSubDir: String(fd.get('runSubDir') || '').trim(),
                  autoInstallToolchain: fd.get('autoInstallToolchain') === 'on',
                };
                if (!isStaticPhp) {
                  payload.execCommand = String(fd.get('execCommand') || '').trim();
                }
                const res = await api(
                  'POST',
                  `/api/apps/${encodeURIComponent(currentApp.id)}/zero-node/build`,
                  payload,
                  { timeoutMs: 300000, keepAlive: true },
                );
                lastLogs = Array.isArray(res.logs) ? res.logs : [];
                renderReport(res.report, res.app || currentApp);
                if (res.success) {
                  toast(t(`Đã build & đồng bộ Zero-Node thành công cho ${currentApp.domain}.`, `Zero-Node build & sync succeeded for ${currentApp.domain}.`));
                } else {
                  toast(t(`Build Zero-Node có cảnh báo/lỗi — xem nhật ký bên dưới.`, `Zero-Node build reported errors — see logs below.`), 'err');
                }
                if (typeof onRefresh === 'function') {
                  try { await onRefresh(); } catch (_) {}
                }
              } catch (err) {
                if (errEl) {
                  errEl.className = 'alert-err';
                  errEl.textContent = err.message || t('Build Zero-Node thất bại.', 'Zero-Node build failed.');
                }
                if (logPre) {
                  logPre.textContent = err.message || String(err);
                }
                toast(err.message, 'err');
              }
            });
          });
        }

        async function loadReport() {
          try {
            const report = await api('GET', `/api/apps/${encodeURIComponent(app.id)}/zero-node`);
            renderReport(report, app);
          } catch (err) {
            if (root) {
              root.innerHTML = `<div class="alert-err">${esc(err.message || t('Không thể kiểm tra cấu hình Zero-Node.', 'Failed to inspect Zero-Node state.'))}</div>`;
            }
          }
        }

        loadReport();
      },
    },
  );
}

function suggestNextInternalPort(existingApps = []) {
  const reserved = new Set([22, 25, 53, 80, 443, 888, 3306, 5050, 5432, 6379, 8443]);
  const panelPort = Number(state.boot?.panelPort || 8443);
  if (panelPort > 0) reserved.add(panelPort);
  (Array.isArray(existingApps) ? existingApps : []).forEach((a) => {
    const p = Number(a?.internalPort || 0);
    if (p > 0) reserved.add(p);
  });
  for (let p = 3001; p <= 9999; p += 1) {
    if (!reserved.has(p)) return p;
  }
  return 8081;
}

function openDeployModal(container, existingApps = []) {
  const suggestedPort = suggestNextInternalPort(existingApps);
  const runtimeOptionsHtml = RUNTIME_GROUPS.map(
    (grp) => `<optgroup label="${esc(t(grp.labelVi, grp.labelEn))}">
      ${grp.items.map((r) => `<option value="${esc(r)}">${esc(r)}</option>`).join('')}
    </optgroup>`,
  ).join('');

  openModal(t('Triển khai Website mới / Tự động Deploy bằng Link Git', 'Deploy New Website / Git Auto-Deploy'), `
    <form id="deploy-app-form">
      <div id="deploy-app-err"></div>
      <div class="form-grid">
        <div class="field">
          <label>${esc(t('Tên miền chính', 'Primary Domain'))}</label>
          <input class="input mono" id="deploy-domain-input" name="domain" inputmode="url" autocapitalize="none" autocorrect="off" spellcheck="false" placeholder="app.example.com" required />
        </div>
        <div class="field">
          <label>${esc(t('Tên hiển thị', 'Display Name'))}</label>
          <input class="input" id="deploy-name-input" name="name" placeholder="My Web App" required />
        </div>
        <div class="field">
          <label>${esc(t('Tên miền phụ / Aliases (tùy chọn, phân cách dấu phẩy)', 'Domain Aliases (optional, comma-separated)'))}</label>
          <input class="input mono" id="deploy-aliases-input" name="aliases" autocapitalize="none" autocorrect="off" spellcheck="false" placeholder="www.app.example.com" />
        </div>
        <div class="field">
          <label>Framework / Runtime</label>
          <select class="select" id="deploy-framework-select" name="framework">
            ${runtimeOptionsHtml}
          </select>
        </div>
        <div class="field" id="deploy-port-field" style="display:none">
          <label id="deploy-port-label">${esc(t('Cổng nội bộ (để 0 = tự cấp cổng trống)', 'Internal Port (0 = auto-assign free port)'))}</label>
          <input class="input mono" id="deploy-port-input" name="internalPort" type="number" value="${esc(suggestedPort)}" min="0" max="65535" />
        </div>
        <div class="field" id="deploy-exec-field" style="display:none">
          <label>${esc(t('Lệnh khởi chạy (tùy chọn)', 'Start Command (optional)'))}</label>
          <input class="input mono" id="deploy-exec-input" name="execCommand" placeholder="(để trống = tự nhận từ package.json)" />
        </div>
        <div class="field" id="deploy-git-field">
          <label>${esc(t('Git Repository URL (tùy chọn — HTTPS / SSH / link /tree/branch)', 'Git Repository URL (optional — HTTPS / SSH / /tree/branch)'))}</label>
          <input class="input mono" name="gitRepoUrl" placeholder="https://github.com/org/repo.git" />
        </div>
        <div class="field" id="deploy-branch-field">
          <label>${esc(t('Nhánh Git (Branch — để trống = tự nhận main/master)', 'Git Branch (blank = auto-detect main/master)'))}</label>
          <input class="input mono" name="gitBranch" placeholder="main" value="main" />
        </div>
        <div class="field" id="deploy-build-field">
          <label>${esc(t('Lệnh Build tùy chỉnh (Zero-Node — tùy chọn)', 'Custom Build Command (Zero-Node — optional)'))}</label>
          <input class="input mono" id="deploy-build-input" name="buildScript" placeholder="${esc(t('để trống = tự build bằng Bun / Tailwind Oxide', 'blank = auto-build with Bun / Tailwind Oxide'))}" />
        </div>
        <div class="field" id="deploy-subdir-field">
          <label>${esc(t('Thư mục chạy con (Subdirectory — ví dụ: public / dist / frontend)', 'Subdirectory (optional — e.g. public / dist / frontend)'))}</label>
          <input class="input mono" id="deploy-subdir-input" name="runSubDir" placeholder="(để trống = thư mục gốc)" />
        </div>
      </div>

      <div id="deploy-zn-hint" class="alert-info" style="margin-top:8px">
        ${esc(t(
          '⚡ Zero-Node Full-Stack: Mã nguồn Vite/React/Vue/Next/Nuxt/SvelteKit/Astro/Tailwind/PHP+Vite đều tự động cài gói & biên dịch bằng Bun + Tailwind Oxide + shim node/npm/npx/pnpm/yarn/bunx (không cần Node.js). Nếu chưa có link Git, bạn cứ tạo site rồi upload mã nguồn trong Quản lý Tệp và bấm "⚡ Zero-Node Build".',
          '⚡ Zero-Node Full-Stack: Deployed Vite/React/Vue/Next/Nuxt/SvelteKit/Astro/Tailwind/PHP+Vite sources are built & run automatically with Bun + Tailwind Oxide + node/npm/npx/pnpm/yarn/bunx shims (no Node.js needed). Without a Git URL, create the site, upload code in File Manager, and click "⚡ Zero-Node Build".',
        ))}
      </div>

      <div id="deploy-rp-hint" class="alert-info" style="display:none;margin-top:8px">
        ${esc(t(
          'Chế độ Reverse Proxy: Chuyển tiếp trực tiếp lưu lượng HTTP/HTTPS/WebSocket tới dịch vụ đã chạy sẵn trên 127.0.0.1:<port> (ví dụ Docker container, Gitea, n8n…) mà không tạo systemd unit mới.',
          'Reverse Proxy mode: Forwards HTTP/HTTPS/WebSocket traffic directly to an existing upstream listening on 127.0.0.1:<port> (e.g. Docker container, Gitea, n8n) without creating a new systemd unit.',
        ))}
      </div>

      <div class="surface-subtle" style="margin:12px 0;padding:12px 14px">
        <label class="checkbox-row" style="margin-bottom:8px">
          <input type="checkbox" name="createDatabase" id="deploy-create-db-chk" />
          <span><strong>${esc(t('Tự động tạo Database đi kèm', 'Auto-create linked SQL Database'))}</strong> (MariaDB 11.4 / PostgreSQL 17 / SQLite 3 · ${esc(t('tự nạp biến môi trường DATABASE_URL', 'auto-injects DATABASE_URL env'))})</span>
        </label>
        <div class="form-grid" id="deploy-db-fields" style="display:none">
          <div class="field">
            <label>${esc(t('Hệ quản trị SQL', 'SQL Engine'))}</label>
            <select class="select" name="dbEngine" id="deploy-db-engine">
              <option value="MariaDB 11.4">MariaDB 11.4</option>
              <option value="PostgreSQL 17">PostgreSQL 17</option>
              <option value="SQLite 3 (WAL · Pure Rust)">SQLite 3 (WAL · Pure Rust)</option>
            </select>
          </div>
          <div class="field">
            <label>${esc(t('Tên Database (để trống = tự đặt theo tên miền)', 'Database Name (blank = derive from domain)'))}</label>
            <input class="input mono" name="dbName" placeholder="app_prod_db" />
          </div>
          <div class="field" id="deploy-db-user-field">
            <label>${esc(t('Tài khoản DB (để trống = tự sinh)', 'DB Username (blank = auto-generate)'))}</label>
            <input class="input mono" name="dbUser" placeholder="app_usr" />
          </div>
          <div class="field" id="deploy-db-pass-field">
            <label>${esc(t('Mật khẩu DB (để trống = tự sinh bảo mật)', 'DB Password (blank = auto-generate)'))}</label>
            <input class="input mono" name="dbPassword" type="password" placeholder="${esc(t('Tự động tạo mật khẩu mạnh', 'Auto-generate strong password'))}" />
          </div>
        </div>
      </div>

      <div class="row" style="margin:8px 0 14px;flex-wrap:wrap;gap:14px">
        <label class="checkbox-row"><input type="checkbox" name="sslEnabled" checked /><span>${esc(t('Tự động cấp SSL / HTTPS', 'Auto-Issue SSL / HTTPS'))}</span></label>
        <label class="checkbox-row" id="deploy-ws-chk-wrap" style="display:none"><input type="checkbox" name="websocketEnabled" checked /><span>${esc(t('Hỗ trợ WebSocket', 'Enable WebSocket Proxy'))}</span></label>
        <label class="checkbox-row"><input type="checkbox" name="http3Quic" /><span>HTTP/3 QUIC</span></label>
      </div>
      <div id="deploy-progress-note" class="muted" style="font-size:12px;margin-bottom:10px;display:none"></div>
      <div class="row" style="justify-content:flex-end">
        <button type="submit" class="btn btn-primary" id="deploy-submit-btn">${esc(t('Tạo & Triển khai', 'Create & Deploy'))}</button>
      </div>
    </form>
  `, {
    large: true,
    onMount(body) {
      const domInp = body.querySelector('#deploy-domain-input');
      const nameInp = body.querySelector('#deploy-name-input');
      const fwSel = body.querySelector('#deploy-framework-select');
      const portField = body.querySelector('#deploy-port-field');
      const portLabel = body.querySelector('#deploy-port-label');
      const portInp = body.querySelector('#deploy-port-input');
      const execField = body.querySelector('#deploy-exec-field');
      const execInp = body.querySelector('#deploy-exec-input');
      const gitField = body.querySelector('#deploy-git-field');
      const branchField = body.querySelector('#deploy-branch-field');
      const buildField = body.querySelector('#deploy-build-field');
      const subdirField = body.querySelector('#deploy-subdir-field');
      const subdirInp = body.querySelector('#deploy-subdir-input');
      const wsWrap = body.querySelector('#deploy-ws-chk-wrap');
      const rpHint = body.querySelector('#deploy-rp-hint');
      const znHint = body.querySelector('#deploy-zn-hint');

      nameInp?.addEventListener('input', () => {
        nameInp.dataset.touched = nameInp.value.trim() ? '1' : '';
      });

      domInp?.addEventListener('input', () => {
        if (nameInp && !nameInp.dataset.touched) {
          const clean = normalizeDomainInput(domInp.value);
          if (clean) nameInp.value = clean;
        }
      });

      domInp?.addEventListener('blur', () => {
        const clean = normalizeDomainInput(domInp.value);
        domInp.value = clean;
        if (nameInp && !nameInp.dataset.touched && clean) {
          nameInp.value = clean;
        }
      });

      function syncRuntimeFields() {
        const fw = String(fwSel?.value || 'Static HTML / SPA');
        const lower = fw.toLowerCase();
        const isStaticPhp = isStaticOrPhpFramework(fw);
        const isRp = isReverseProxyFramework(fw);

        if (isStaticPhp) {
          if (portField) portField.style.display = 'none';
          if (execField) execField.style.display = 'none';
          if (wsWrap) wsWrap.style.display = 'none';
          if (rpHint) rpHint.style.display = 'none';
          if (znHint) znHint.style.display = 'block';
          if (gitField) gitField.style.display = '';
          if (branchField) branchField.style.display = '';
          if (buildField) buildField.style.display = '';
          if (subdirField) subdirField.style.display = '';
          if (subdirInp) {
            subdirInp.placeholder = lower.includes('php')
              ? t('public (cho Laravel) hoặc để trống', 'public (for Laravel) or leave blank')
              : (lower.includes('vite') ? t('dist (tự động nhận nếu để trống)', 'dist (auto-detected if blank)') : t('(để trống = thư mục gốc)', '(blank = root directory)'));
          }
        } else if (isRp) {
          if (portField) portField.style.display = '';
          if (portLabel) portLabel.textContent = t('Cổng đích Upstream (127.0.0.1:<port>)', 'Upstream Target Port (127.0.0.1:<port>)');
          if (portInp && (!portInp.value || Number(portInp.value) === 0)) portInp.value = '3000';
          if (execField) execField.style.display = 'none';
          if (gitField) gitField.style.display = 'none';
          if (branchField) branchField.style.display = 'none';
          if (buildField) buildField.style.display = 'none';
          if (subdirField) subdirField.style.display = 'none';
          if (wsWrap) wsWrap.style.display = '';
          if (rpHint) rpHint.style.display = 'block';
          if (znHint) znHint.style.display = 'none';
        } else {
          if (portField) portField.style.display = '';
          if (portLabel) portLabel.textContent = t('Cổng nội bộ (để 0 = tự cấp cổng trống)', 'Internal Port (0 = auto-assign free port)');
          if (portInp && (!portInp.value || Number(portInp.value) === 0)) portInp.value = String(suggestedPort);
          if (execField) execField.style.display = '';
          if (gitField) gitField.style.display = '';
          if (branchField) branchField.style.display = '';
          if (buildField) buildField.style.display = '';
          if (subdirField) subdirField.style.display = '';
          if (wsWrap) wsWrap.style.display = '';
          if (rpHint) rpHint.style.display = 'none';
          if (znHint) {
            const isNative = lower.includes('python') || lower.includes('go') || lower.includes('rust') || lower.includes('axum') || lower.includes('actix');
            znHint.style.display = isNative ? 'none' : 'block';
          }
          if (execInp) {
            if (lower.includes('python')) {
              execInp.placeholder = 'uvicorn main:app --host 127.0.0.1 --port $PORT';
            } else if (lower.includes('go')) {
              execInp.placeholder = './app (hoặc để trống = tự nhận binary Go)';
            } else if (lower.includes('rust') || lower.includes('axum') || lower.includes('actix')) {
              execInp.placeholder = './target/release/app (để trống = tự nhận)';
            } else if (lower.includes('deno')) {
              execInp.placeholder = 'deno task start (để trống = tự nhận từ deno.json)';
            } else {
              execInp.placeholder = t('(để trống = tự nhận từ package.json / Bun)', '(blank = auto-detect from package.json / Bun)');
            }
          }
        }
      }

      fwSel?.addEventListener('change', syncRuntimeFields);
      syncRuntimeFields();

      const dbChk = body.querySelector('#deploy-create-db-chk');
      const dbBox = body.querySelector('#deploy-db-fields');
      const dbEngSel = body.querySelector('#deploy-db-engine');
      const dbUserField = body.querySelector('#deploy-db-user-field');
      const dbPassField = body.querySelector('#deploy-db-pass-field');

      function syncDbEngineFields() {
        const isSqlite = String(dbEngSel?.value || '').toLowerCase().includes('sqlite');
        if (dbUserField) dbUserField.style.display = isSqlite ? 'none' : '';
        if (dbPassField) dbPassField.style.display = isSqlite ? 'none' : '';
      }

      dbChk?.addEventListener('change', () => {
        if (dbBox) dbBox.style.display = dbChk.checked ? 'grid' : 'none';
        syncDbEngineFields();
      });
      dbEngSel?.addEventListener('change', syncDbEngineFields);

      setTimeout(() => domInp?.focus(), 20);

      body.querySelector('#deploy-app-form')?.addEventListener('submit', async (e) => {
        e.preventDefault();
        const sub = body.querySelector('#deploy-submit-btn');
        const errBox = body.querySelector('#deploy-app-err');
        const progNote = body.querySelector('#deploy-progress-note');
        if (errBox) {
          errBox.className = '';
          errBox.textContent = '';
        }
        await withBusy(sub, async () => {
          const fd = new FormData(e.target);
          const framework = String(fd.get('framework') || 'Static HTML / SPA');
          const domain = normalizeDomainInput(fd.get('domain'));
          if (domInp) domInp.value = domain;
          const displayName = String(fd.get('name') || '').trim() || domain;
          const aliases = String(fd.get('aliases') || '')
            .split(',')
            .map((s) => normalizeDomainInput(s))
            .filter((s) => s && s !== domain);

          const isStaticPhp = isStaticOrPhpFramework(framework);
          const isRp = isReverseProxyFramework(framework);
          const rawPort = Number(fd.get('internalPort') || 0);
          if (isRp && (!rawPort || rawPort < 1 || rawPort > 65535)) {
            const msg = t('Vui lòng nhập cổng đích Upstream hợp lệ (1–65535) cho Reverse Proxy.', 'Please enter a valid Upstream target port (1–65535) for Reverse Proxy.');
            if (errBox) {
              errBox.className = 'alert-err';
              errBox.textContent = msg;
            }
            toast(msg, 'err');
            return;
          }

          const gitRepoUrl = isRp ? '' : String(fd.get('gitRepoUrl') || '').trim();
          const createDatabase = fd.get('createDatabase') === 'on';
          if (progNote) {
            progNote.style.display = 'block';
            progNote.textContent = gitRepoUrl
              ? t(
                  'Đang clone Git repository, tự động build tài nguyên (Bun/Tailwind/Composer/Cargo) và kích hoạt vhost...',
                  'Cloning Git repository, building assets (Bun/Tailwind/Composer/Cargo), and activating vhost...',
                )
              : t(
                  'Đang khởi tạo website, kiểm chứng cấu hình vhost và dịch vụ...',
                  'Provisioning website, validating vhost config, and starting services...',
                );
          }
          try {
            await api('POST', '/api/apps', {
              name: displayName,
              framework,
              domain,
              aliases,
              internalPort: isStaticPhp ? 0 : rawPort,
              workingDir: '',
              runSubDir: isRp ? '' : String(fd.get('runSubDir') || '').trim(),
              execCommand: (isStaticPhp || isRp) ? '' : String(fd.get('execCommand') || '').trim(),
              workers: 1,
              memoryLimitMb: 256,
              sslEnabled: fd.get('sslEnabled') === 'on',
              http3Quic: fd.get('http3Quic') === 'on',
              websocketEnabled: isStaticPhp ? false : fd.get('websocketEnabled') === 'on',
              rateLimitRps: 0,
              createDatabase,
              dbEngine: createDatabase ? String(fd.get('dbEngine') || 'MariaDB 11.4') : '',
              dbName: createDatabase ? String(fd.get('dbName') || '').trim() : '',
              dbUser: createDatabase ? String(fd.get('dbUser') || '').trim() : '',
              dbPassword: createDatabase ? String(fd.get('dbPassword') || '').trim() : '',
              createFtp: false,
              ftpUser: '',
              gitRepoUrl,
              gitBranch: String(fd.get('gitBranch') || '').trim() || 'main',
              buildScript: isRp ? '' : String(fd.get('buildScript') || '').trim(),
            }, { timeoutMs: 240000, keepAlive: true });
            closeModal({ force: true });
            toast(
              gitRepoUrl
                ? t(`Đã clone Git, build & triển khai ${domain} thành công.`, `Cloned Git, built, and deployed ${domain} successfully.`)
                : t(`Đã triển khai website ${domain} thành công.`, `Deployed website ${domain} successfully.`),
            );
            await renderApps(container);
          } catch (err) {
            if (progNote) progNote.style.display = 'none';
            if (errBox) {
              errBox.className = 'alert-err';
              errBox.textContent = err.message || 'Triển khai thất bại.';
            }
            toast(err.message, 'err');
          }
        });
      });
    },
  });
}

// ============================================================================
// 3. PRO SAFEPATH FILE MANAGER v2.0
// ============================================================================
export async function renderFiles(container, renderSeq = state.renderSeq) {
  const apps = await api('GET', '/api/apps', undefined, { noCache: true });
  if (!isActiveRender(renderSeq, 'files')) return;
  if (!Array.isArray(apps) || !apps.length) {
    container.innerHTML = `
      <div class="page-head"><h1 class="page-title">${esc(t('Quản lý Tệp', 'File Manager'))}</h1></div>
      <div class="surface"><div class="empty-state">${esc(t('Cần tạo ít nhất 1 website trước khi duyệt tệp trong /www/wwwroot.', 'Create at least one website first before browsing files in /www/wwwroot.'))}</div></div>
    `;
    return;
  }

  let savedAppId = state.selectedFileAppId || '';
  if (!savedAppId) {
    try { savedAppId = sessionStorage.getItem('fp_files_app_id') || ''; } catch (_) {}
  }
  let selectedAppId = apps.some((a) => a.id === savedAppId) ? savedAppId : apps[0].id;
  state.selectedFileAppId = selectedAppId;
  try { sessionStorage.setItem('fp_files_app_id', selectedAppId); } catch (_) {}

  let currentDir = '/';
  let rawNodes = [];
  let searchQuery = '';
  let showDotfiles = true;
  let sortBy = 'name'; // 'name' | 'size' | 'modified' | 'perms'
  let sortDir = 'asc'; // 'asc' | 'desc'
  let uploadStatusText = '';
  let autoExtractUploads = false;
  const selectedIds = new Set();
  // Clipboard state persisted across folder navigation within this view
  let clipboard = null; // { appId, fileIds: [], names: [], op: 'copy' | 'move' }

  const isArchiveName = (name) => /\.(zip|tar\.gz|tgz|tar\.zst)$/i.test(String(name || ''));
  const isImageName = (name) => /\.(png|jpe?g|gif|webp|svg|ico|avif|bmp)$/i.test(String(name || ''));
  const isBinaryUneditable = (name) => /\.(zip|tar|gz|tgz|zst|7z|rar|png|jpe?g|gif|webp|ico|avif|bmp|pdf|woff2?|ttf|otf|eot|mp4|webm|mp3|wasm|so|exe|bin|sqlite3?|db)$/i.test(String(name || ''));

  function fmtShortDate(iso) {
    if (!iso) return '—';
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return String(iso).slice(0, 19);
    const pad = (n) => String(n).padStart(2, '0');
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  async function fetchAuthBlob(urlPath) {
    const headers = { 'X-Requested-With': 'FerrousPanel-UI' };
    const resp = await fetch(urlPath, { method: 'GET', credentials: 'same-origin', headers });
    if (!resp.ok) {
      let msg = `HTTP ${resp.status}`;
      try {
        const j = await resp.json();
        if (j?.error) msg = j.error;
      } catch (_) {}
      throw new Error(msg);
    }
    return resp.blob();
  }

  async function downloadSingleFile(node) {
    try {
      const blob = await fetchAuthBlob(
        `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(node.id)}/download`,
      );
      const objUrl = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = objUrl;
      a.download = node.name || 'download';
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(objUrl), 5000);
      toast(t(`Đang tải xuống ${node.name}`, `Downloading ${node.name}`));
    } catch (err) {
      toast(err.message, 'err');
    }
  }

  async function previewImageNode(node) {
    try {
      const blob = await fetchAuthBlob(
        `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(node.id)}/download?inline=true`,
      );
      const objUrl = URL.createObjectURL(blob);
      openModal(
        `${t('Xem trước:', 'Preview:')} ${node.path} (${fmtBytes(node.sizeBytes)})`,
        `
          <div style="display:flex;flex-direction:column;align-items:center;gap:14px">
            <div style="max-width:100%;max-height:62vh;overflow:auto;padding:14px;background:#090d16;border:1px solid var(--border);border-radius:8px;text-align:center">
              <img src="${esc(objUrl)}" alt="${esc(node.name)}" style="max-width:100%;max-height:56vh;object-fit:contain" />
            </div>
            <div class="row" style="justify-content:flex-end;width:100%">
              <button type="button" class="btn btn-primary" id="fm-prev-dl">${esc(t('Tải tệp xuống', 'Download File'))}</button>
            </div>
          </div>
        `,
        {
          large: true,
          onClose: () => URL.revokeObjectURL(objUrl),
          onMount(body) {
            body.querySelector('#fm-prev-dl')?.addEventListener('click', () => downloadSingleFile(node));
          },
        },
      );
    } catch (err) {
      toast(err.message, 'err');
    }
  }

  async function uploadMultipleFiles(fileList) {
    const files = Array.from(fileList || []);
    if (!files.length) return;
    let uploadedCount = 0;
    let extractedCount = 0;
    try {
      for (let i = 0; i < files.length; i += 1) {
        const file = files[i];
        uploadStatusText = t(
          `Đang tải lên (${i + 1}/${files.length}): ${file.name} (${fmtBytes(file.size)})…`,
          `Uploading (${i + 1}/${files.length}): ${file.name} (${fmtBytes(file.size)})…`,
        );
        drawView();
        const buf = await file.arrayBuffer();
        const url = `/api/files/${encodeURIComponent(selectedAppId)}/upload-raw?parentDir=${encodeURIComponent(currentDir)}&fileName=${encodeURIComponent(file.name)}`;
        await api('POST', url, buf, { rawBody: true, contentType: 'application/octet-stream', timeoutMs: 180000 });
        uploadedCount += 1;
        if (autoExtractUploads && isArchiveName(file.name)) {
          const fresh = await api(
            'GET',
            `/api/files/${encodeURIComponent(selectedAppId)}?dir=${encodeURIComponent(currentDir)}`,
            undefined,
            { noCache: true },
          );
          const uploadedNode = (Array.isArray(fresh) ? fresh : []).find((n) => n.name === file.name);
          if (uploadedNode) {
            await api(
              'POST',
              `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(uploadedNode.id)}/extract`,
              { targetDir: currentDir },
            );
            extractedCount += 1;
          }
        }
      }
      uploadStatusText = '';
      toast(
        extractedCount > 0
          ? t(
              `Đã tải lên ${uploadedCount} tệp & tự động giải nén ${extractedCount} gói lưu trữ.`,
              `Uploaded ${uploadedCount} file(s) & auto-extracted ${extractedCount} archive(s).`,
            )
          : t(`Đã tải lên ${uploadedCount} tệp thành công.`, `Uploaded ${uploadedCount} file(s) successfully.`),
      );
      await loadNodes();
    } catch (err) {
      uploadStatusText = '';
      toast(err.message, 'err');
      await loadNodes();
    }
  }

  function computeVisibleNodes() {
    const q = searchQuery.trim().toLowerCase();
    const filtered = rawNodes.filter((n) => {
      if (!showDotfiles && String(n.name || '').startsWith('.')) return false;
      if (q && !String(n.name || '').toLowerCase().includes(q)) return false;
      return true;
    });
    const mult = sortDir === 'asc' ? 1 : -1;
    filtered.sort((a, b) => {
      const aDir = a.type === 'directory' ? 0 : 1;
      const bDir = b.type === 'directory' ? 0 : 1;
      if (aDir !== bDir) return aDir - bDir;
      if (sortBy === 'size') {
        return ((Number(a.sizeBytes) || 0) - (Number(b.sizeBytes) || 0)) * mult;
      }
      if (sortBy === 'modified') {
        return String(a.modifiedAt || '').localeCompare(String(b.modifiedAt || '')) * mult;
      }
      if (sortBy === 'perms') {
        return String(a.permissions || '').localeCompare(String(b.permissions || '')) * mult;
      }
      return String(a.name || '').localeCompare(String(b.name || ''), undefined, { numeric: true, sensitivity: 'base' }) * mult;
    });
    return filtered;
  }

  async function loadNodes() {
    const nodes = await api(
      'GET',
      `/api/files/${encodeURIComponent(selectedAppId)}?dir=${encodeURIComponent(currentDir)}`,
      undefined,
      { noCache: true },
    );
    if (!isActiveRender(renderSeq, 'files')) return;
    rawNodes = Array.isArray(nodes) ? nodes : [];
    const validIds = new Set(rawNodes.map((n) => n.id));
    Array.from(selectedIds).forEach((id) => {
      if (!validIds.has(id)) selectedIds.delete(id);
    });
    drawView();
  }

  function drawView() {
    if (!isActiveRender(renderSeq, 'files')) return;
    const visible = computeVisibleNodes();
    const activeApp = apps.find((a) => a.id === selectedAppId) || apps[0];
    const baseWorkingDir = String(activeApp?.workingDir || `/www/wwwroot/${activeApp?.domain || ''}`).replace(/\/+$/, '');
    const physicalDir = currentDir === '/' ? baseWorkingDir : `${baseWorkingDir}${currentDir}`;
    const allChecked = visible.length > 0 && visible.every((n) => selectedIds.has(n.id));

    const dirSegments = currentDir.split('/').filter(Boolean);
    let accum = '';
    const crumbsHtml = [
      `<button type="button" class="fm-crumb-btn" data-crumb-dir="/">/ (${esc(activeApp?.domain || 'root')})</button>`,
      ...dirSegments.map((seg) => {
        accum += `/${seg}`;
        return `<span class="fm-crumb-sep">/</span><button type="button" class="fm-crumb-btn" data-crumb-dir="${esc(accum)}">${esc(seg)}</button>`;
      }),
    ].join('');

    const dirCount = visible.filter((n) => n.type === 'directory').length;
    const fileCount = visible.length - dirCount;
    const totalVisibleBytes = visible.reduce((sum, n) => sum + (n.type === 'directory' ? 0 : (Number(n.sizeBytes) || 0)), 0);
    const sortArrow = (col) => (sortBy === col ? (sortDir === 'asc' ? '▲' : '▼') : '');
    const hasClip = clipboard && clipboard.appId === selectedAppId && clipboard.fileIds.length > 0;

    container.innerHTML = `
      <div class="page-head">
        <div>
          <h1 class="page-title">${esc(t('Quản lý Tệp (SafePath Pro)', 'File Manager (SafePath Pro)'))}</h1>
          <p class="page-desc">${esc(t('Kéo-thả đa tệp, trình sửa code có số dòng (Ctrl+S), sao chép/di chuyển, tải xuống, phân quyền trực quan và đồng bộ tức thời với Web Server.', 'Multi-file drag & drop upload, IDE code editor with line numbers (Ctrl+S), copy/move clipboard, direct download, interactive chmod, and live Web Server sync.'))}</p>
        </div>
        <div class="row" style="flex-wrap:wrap;gap:6px">
          <select class="select" id="fm-app-select" style="width:auto;min-width:205px">
            ${apps.map((a) => `<option value="${esc(a.id)}" ${a.id === selectedAppId ? 'selected' : ''}>${esc(a.domain)}</option>`).join('')}
          </select>
          <button type="button" class="btn btn-sm" id="fm-new-file">+ ${esc(t('Tạo tệp', 'New File'))}</button>
          <button type="button" class="btn btn-sm" id="fm-new-dir">+ ${esc(t('Tạo thư mục', 'New Folder'))}</button>
          ${activeApp && !isReverseProxyFramework(activeApp.framework) ? `<button type="button" class="btn btn-sm" id="fm-zero-node-btn" title="${esc(t('Cài gói & Build mã nguồn bằng Bun + Tailwind Oxide (Zero-Node) ngay sau khi tải lên', 'Install & Build uploaded source code with Bun + Tailwind Oxide (Zero-Node)'))}">⚡ ${esc(t('Zero-Node Build', 'Zero-Node Build'))}</button>` : ''}
          <button type="button" class="btn btn-sm" id="fm-compress-btn">${esc(t('Nén .zip', 'Compress .zip'))}</button>
          <button type="button" class="btn btn-sm" id="fm-remote-dl-btn">${esc(t('Tải từ URL', 'Fetch URL'))}</button>
          <button type="button" class="btn btn-sm" id="fm-chmod-btn" title="0755 dirs / 0644 files">${esc(t('Chuẩn hóa Quyền', 'Reset Perms'))}</button>
          <button type="button" class="btn btn-sm btn-danger" id="fm-wipe-all-btn">${esc(t('Dọn sạch mã nguồn', 'Wipe Source'))}</button>
          <label class="btn btn-sm btn-primary" style="cursor:pointer">
            ↑ ${esc(t('Tải tệp lên', 'Upload Files'))}
            <input type="file" id="fm-upload-input" multiple hidden />
          </label>
        </div>
      </div>

      ${capBannerHtml(['files'])}

      <section class="surface fm-dropzone" id="fm-dropzone" style="padding:0;overflow:hidden">
        <div class="fm-toolbar">
          <div class="row" style="flex-wrap:wrap;gap:6px">
            ${currentDir !== '/' ? `<button type="button" class="btn btn-sm" id="fm-up-btn">↑ ${esc(t('Lên 1 cấp', 'Up'))}</button>` : ''}
            <div class="fm-crumbs">${crumbsHtml}</div>
            <button type="button" class="btn btn-sm" id="fm-jump-btn" title="${esc(t('Nhập đường dẫn nhanh', 'Jump to directory'))}">${esc(t('Đi tới…', 'Go to…'))}</button>
            <button type="button" class="btn btn-sm" id="fm-copy-path-btn" title="${esc(physicalDir)}">${esc(t('Copy Path', 'Copy Path'))}</button>
          </div>
          <div class="row" style="flex-wrap:wrap;gap:8px">
            <input type="search" class="input" id="fm-search-input" value="${esc(searchQuery)}" placeholder="${esc(t('Lọc tên tệp/thư mục…', 'Filter files/folders…'))}" style="width:190px;min-height:32px;padding:4px 9px" />
            <label class="row" style="font-size:12px;gap:5px;cursor:pointer" title="${esc(t('Hiển thị các tệp ẩn (.env, .git, .htaccess)', 'Show hidden dotfiles (.env, .git, .htaccess)'))}">
              <input type="checkbox" id="fm-dotfiles-chk" ${showDotfiles ? 'checked' : ''} />
              <span>${esc(t('Tệp ẩn', 'Dotfiles'))}</span>
            </label>
            <label class="row" style="font-size:12px;gap:5px;cursor:pointer" title="${esc(t('Tự động giải nén gói .zip / .tar.gz ngay sau khi tải lên', 'Automatically extract .zip / .tar.gz archives after uploading'))}">
              <input type="checkbox" id="fm-auto-extract-chk" ${autoExtractUploads ? 'checked' : ''} />
              <span>${esc(t('Tự giải nén', 'Auto-Extract'))}</span>
            </label>
            <button type="button" class="btn btn-sm" id="fm-reload-btn">↻ ${esc(t('Làm mới', 'Refresh'))}</button>
          </div>
        </div>

        ${uploadStatusText ? `
          <div class="fm-clipboard-bar">
            <strong class="mono">${esc(uploadStatusText)}</strong>
          </div>
        ` : ''}

        ${(selectedIds.size > 0 || hasClip) ? `
          <div class="fm-clipboard-bar">
            <div class="row" style="flex-wrap:wrap;gap:8px">
              ${selectedIds.size > 0 ? `
                <strong>${esc(t(`Đã chọn ${selectedIds.size} mục`, `${selectedIds.size} selected`))}</strong>
                <button type="button" class="btn btn-sm" id="fm-clip-copy">${esc(t('Sao chép', 'Copy'))}</button>
                <button type="button" class="btn btn-sm" id="fm-clip-cut">${esc(t('Cắt / Di chuyển', 'Cut / Move'))}</button>
                <button type="button" class="btn btn-sm" id="fm-move-modal-btn">${esc(t('Chuyển tới…', 'Move to…'))}</button>
                <button type="button" class="btn btn-sm btn-danger" id="fm-del-selected-btn">${esc(t('Xóa đã chọn', 'Delete Selected'))} (${selectedIds.size})</button>
              ` : ''}
              ${hasClip ? `
                <span class="mono">📋 ${esc(clipboard.op === 'move' ? t('Đang cắt', 'Cut') : t('Đang sao chép', 'Copied'))}: <strong>${clipboard.fileIds.length}</strong> ${esc(t('mục', 'item(s)'))}</span>
                <button type="button" class="btn btn-sm btn-primary" id="fm-clip-paste">${esc(t(`Dán vào ${currentDir}`, `Paste into ${currentDir}`))}</button>
                <button type="button" class="btn btn-sm" id="fm-clip-clear">${esc(t('Bỏ nhớ tạm', 'Clear'))}</button>
              ` : ''}
            </div>
            <span class="meta-line mono">${esc(physicalDir)}</span>
          </div>
        ` : ''}

        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr>
                <th style="width:36px"><input type="checkbox" id="fm-select-all" ${allChecked ? 'checked' : ''} ${visible.length ? '' : 'disabled'} /></th>
                <th><button type="button" class="fm-sort-btn" data-fm-sort="name">${esc(t('Tên', 'Name'))} ${sortArrow('name')}</button></th>
                <th>${esc(t('Loại', 'Type'))}</th>
                <th><button type="button" class="fm-sort-btn" data-fm-sort="perms">${esc(t('Quyền / Chủ sở hữu', 'Perms / Owner'))} ${sortArrow('perms')}</button></th>
                <th><button type="button" class="fm-sort-btn" data-fm-sort="modified">${esc(t('Cập nhật', 'Modified'))} ${sortArrow('modified')}</button></th>
                <th class="right"><button type="button" class="fm-sort-btn" data-fm-sort="size">${esc(t('Kích thước', 'Size'))} ${sortArrow('size')}</button></th>
                <th class="right">${esc(t('Thao tác', 'Actions'))}</th>
              </tr>
            </thead>
            <tbody>
              ${
                visible.length
                  ? visible.map((n) => {
                    const isDir = n.type === 'directory';
                    const isSymlink = String(n.symbolicPerms || '').startsWith('l');
                    const canEdit = !isDir && !isSymlink && !isBinaryUneditable(n.name);
                    const canPreview = !isDir && !isSymlink && isImageName(n.name);
                    const canDownload = !isDir && !isSymlink;
                    const icon = isDir ? '📁' : (isSymlink ? '🔗' : (isArchiveName(n.name) ? '📦' : (canPreview ? '🖼️' : '📄')));
                    return `
                    <tr>
                      <td><input type="checkbox" data-sel-file="${esc(n.id)}" ${selectedIds.has(n.id) ? 'checked' : ''} /></td>
                      <td>
                        <div class="row" style="gap:7px">
                          <span>${icon}</span>
                          ${isDir
                            ? `<button type="button" class="btn btn-sm mono" data-open-dir="${esc(n.path)}" style="font-weight:600">${esc(n.name)}/</button>`
                            : (canEdit
                              ? `<button type="button" class="fm-crumb-btn mono" data-edit-file="${esc(n.id)}" style="padding:2px 4px;font-weight:500" title="${esc(t('Nhấn để chỉnh sửa tệp', 'Click to edit file'))}">${esc(n.name)}</button>`
                              : `<span class="mono">${esc(n.name)}</span>`)}
                        </div>
                      </td>
                      <td>${esc(isDir ? t('Thư mục', 'Folder') : (isSymlink ? 'Symlink' : t('Tệp', 'File')))}</td>
                      <td>
                        <button type="button" class="fm-perm-btn" data-chmod-file="${esc(n.id)}" data-perms="${esc(n.permissions || (isDir ? '0755' : '0644'))}" data-isdir="${isDir ? '1' : '0'}" data-name="${esc(n.name)}" title="${esc(n.symbolicPerms || '')}">
                          ${esc(n.permissions || (isDir ? '0755' : '0644'))}
                        </button>
                        <span class="meta-line mono" style="margin-left:5px">${esc(n.owner || '')}</span>
                      </td>
                      <td class="mono meta-line">${esc(fmtShortDate(n.modifiedAt))}</td>
                      <td class="right mono">${isDir ? '—' : esc(fmtBytes(n.sizeBytes))}</td>
                      <td class="right">
                        <div class="row" style="justify-content:flex-end;gap:4px;flex-wrap:wrap">
                          ${canPreview ? `<button type="button" class="btn btn-sm" data-preview-file="${esc(n.id)}">${esc(t('Xem', 'Preview'))}</button>` : ''}
                          ${canEdit ? `<button type="button" class="btn btn-sm" data-edit-file="${esc(n.id)}">${esc(t('Sửa', 'Edit'))}</button>` : ''}
                          ${canDownload ? `<button type="button" class="btn btn-sm" data-dl-file="${esc(n.id)}">${esc(t('Tải về', 'Download'))}</button>` : ''}
                          ${!isSymlink ? `<button type="button" class="btn btn-sm" data-dup-file="${esc(n.id)}" title="${esc(t('Nhân bản tại chỗ', 'Duplicate'))}">${esc(t('Nhân bản', 'Duplicate'))}</button>` : ''}
                          <button type="button" class="btn btn-sm" data-rename-file="${esc(n.id)}" data-name="${esc(n.name)}">${esc(t('Đổi tên', 'Rename'))}</button>
                          ${isArchiveName(n.name) ? `<button type="button" class="btn btn-sm btn-primary" data-extract-file="${esc(n.id)}">${esc(t('Giải nén', 'Extract'))}</button>` : ''}
                          <button type="button" class="btn btn-sm btn-danger" data-del-file="${esc(n.id)}" data-name="${esc(n.name)}">${esc(t('Xóa', 'Delete'))}</button>
                        </div>
                      </td>
                    </tr>`;
                  }).join('')
                  : `<tr><td colspan="7" class="empty-state">${esc(searchQuery ? t('Không có tệp nào khớp bộ lọc tìm kiếm.', 'No files match the current filter.') : t('Thư mục trống — kéo thả tệp vào đây để tải lên ngay.', 'Directory is empty — drag & drop files anywhere here to upload.'))}</td></tr>`
              }
            </tbody>
          </table>
        </div>

        <div class="fm-toolbar" style="border-top:1px solid var(--border);border-bottom:none;font-size:12px">
          <div class="meta-line">
            <span class="mono">${esc(physicalDir)}</span>
            <span>·</span>
            <span>${dirCount} ${esc(t('thư mục', 'folders'))}, ${fileCount} ${esc(t('tệp', 'files'))} (${esc(fmtBytes(totalVisibleBytes))})</span>
          </div>
          <div class="meta-line">
            <span>${esc(t('Mẹo: Kéo & thả nhiều tệp trực tiếp vào bảng để tải lên', 'Tip: Drag & drop multiple files onto this table to upload'))}</span>
            <span>·</span>
            <a href="${activeApp?.sslEnabled ? 'https' : 'http'}://${esc(activeApp?.domain || '')}" target="_blank" rel="noopener noreferrer" class="mono">${esc(activeApp?.domain || '')} ↗</a>
          </div>
        </div>
      </section>
    `;

    const nodeById = new Map(rawNodes.map((n) => [n.id, n]));

    // Drag & Drop multi-file upload onto #fm-dropzone
    const dropzone = document.getElementById('fm-dropzone');
    if (dropzone) {
      let dragDepth = 0;
      dropzone.addEventListener('dragenter', (ev) => {
        if (!ev.dataTransfer?.types?.includes('Files')) return;
        ev.preventDefault();
        dragDepth += 1;
        dropzone.classList.add('dragover');
      });
      dropzone.addEventListener('dragover', (ev) => {
        if (!ev.dataTransfer?.types?.includes('Files')) return;
        ev.preventDefault();
      });
      dropzone.addEventListener('dragleave', () => {
        dragDepth = Math.max(0, dragDepth - 1);
        if (dragDepth === 0) dropzone.classList.remove('dragover');
      });
      dropzone.addEventListener('drop', (ev) => {
        ev.preventDefault();
        dragDepth = 0;
        dropzone.classList.remove('dragover');
        if (ev.dataTransfer?.files?.length) {
          uploadMultipleFiles(ev.dataTransfer.files);
        }
      });
    }

    document.getElementById('fm-app-select')?.addEventListener('change', (e) => {
      selectedAppId = e.target.value;
      state.selectedFileAppId = selectedAppId;
      try { sessionStorage.setItem('fp_files_app_id', selectedAppId); } catch (_) {}
      currentDir = '/';
      searchQuery = '';
      selectedIds.clear();
      clipboard = null;
      loadNodes();
    });

    document.getElementById('fm-reload-btn')?.addEventListener('click', () => loadNodes());
    document.getElementById('fm-up-btn')?.addEventListener('click', () => {
      const parts = currentDir.split('/').filter(Boolean);
      parts.pop();
      currentDir = parts.length ? `/${parts.join('/')}` : '/';
      selectedIds.clear();
      loadNodes();
    });
    container.querySelectorAll('[data-crumb-dir]').forEach((btn) => {
      btn.addEventListener('click', () => {
        currentDir = btn.dataset.crumbDir || '/';
        selectedIds.clear();
        loadNodes();
      });
    });
    container.querySelectorAll('[data-open-dir]').forEach((btn) => {
      btn.addEventListener('click', () => {
        currentDir = btn.dataset.openDir || '/';
        selectedIds.clear();
        loadNodes();
      });
    });

    document.getElementById('fm-jump-btn')?.addEventListener('click', () => {
      openModal(t('Đi tới thư mục con', 'Jump to Subdirectory'), `
        <form id="fm-jump-form">
          <div class="field">
            <label>${esc(t('Đường dẫn tương đối trong Website', 'Relative Path inside Website Root'))}</label>
            <input class="input mono" name="dir" value="${esc(currentDir)}" placeholder="/public/assets" required />
          </div>
          <div class="row" style="justify-content:flex-end">
            <button type="submit" class="btn btn-primary">${esc(t('Mở thư mục', 'Open Directory'))}</button>
          </div>
        </form>
      `, {
        onMount(body) {
          const inp = body.querySelector('input[name="dir"]');
          inp?.focus();
          inp?.select();
          body.querySelector('#fm-jump-form')?.addEventListener('submit', async (e) => {
            e.preventDefault();
            let nextDir = String(new FormData(e.target).get('dir') || '/').trim();
            if (!nextDir.startsWith('/')) nextDir = `/${nextDir}`;
            if (nextDir.length > 1) nextDir = nextDir.replace(/\/+$/, '');
            const prevDir = currentDir;
            currentDir = nextDir;
            try {
              await loadNodes();
              closeModal();
            } catch (err) {
              currentDir = prevDir;
              toast(err.message, 'err');
            }
          });
        },
      });
    });

    document.getElementById('fm-copy-path-btn')?.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(physicalDir);
        toast(t(`Đã sao chép đường dẫn: ${physicalDir}`, `Copied path: ${physicalDir}`));
      } catch (_) {
        toast(physicalDir);
      }
    });

    const searchEl = document.getElementById('fm-search-input');
    searchEl?.addEventListener('input', (e) => {
      searchQuery = e.target.value;
      const pos = e.target.selectionStart ?? searchQuery.length;
      drawView();
      const nextSearch = document.getElementById('fm-search-input');
      if (nextSearch) {
        nextSearch.focus();
        try { nextSearch.setSelectionRange(pos, pos); } catch (_) {}
      }
    });

    document.getElementById('fm-dotfiles-chk')?.addEventListener('change', (e) => {
      showDotfiles = e.target.checked;
      drawView();
    });
    document.getElementById('fm-auto-extract-chk')?.addEventListener('change', (e) => {
      autoExtractUploads = e.target.checked;
    });

    container.querySelectorAll('[data-fm-sort]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const col = btn.dataset.fmSort;
        if (sortBy === col) {
          sortDir = sortDir === 'asc' ? 'desc' : 'asc';
        } else {
          sortBy = col;
          sortDir = 'asc';
        }
        drawView();
      });
    });

    document.getElementById('fm-select-all')?.addEventListener('change', (e) => {
      if (e.target.checked) visible.forEach((n) => selectedIds.add(n.id));
      else selectedIds.clear();
      drawView();
    });
    container.querySelectorAll('[data-sel-file]').forEach((chk) => {
      chk.addEventListener('change', () => {
        const fid = chk.dataset.selFile;
        if (chk.checked) selectedIds.add(fid);
        else selectedIds.delete(fid);
        drawView();
      });
    });

    // Clipboard Copy / Cut / Paste / Move Modal
    document.getElementById('fm-clip-copy')?.addEventListener('click', () => {
      const ids = Array.from(selectedIds);
      if (!ids.length) return;
      clipboard = { appId: selectedAppId, fileIds: ids, op: 'copy' };
      toast(t(`Đã lưu ${ids.length} mục vào bộ nhớ tạm (Sao chép). Chọn thư mục đích rồi bấm Dán.`, `Copied ${ids.length} item(s) to clipboard. Navigate to destination and click Paste.`));
      drawView();
    });
    document.getElementById('fm-clip-cut')?.addEventListener('click', () => {
      const ids = Array.from(selectedIds);
      if (!ids.length) return;
      clipboard = { appId: selectedAppId, fileIds: ids, op: 'move' };
      toast(t(`Đã chọn di chuyển ${ids.length} mục. Mở thư mục đích rồi bấm Dán.`, `Marked ${ids.length} item(s) to move. Open destination folder and click Paste.`));
      drawView();
    });
    document.getElementById('fm-clip-clear')?.addEventListener('click', () => {
      clipboard = null;
      drawView();
    });
    document.getElementById('fm-clip-paste')?.addEventListener('click', (e) => {
      if (!hasClip) return;
      withBusy(e.currentTarget, async () => {
        try {
          await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/transfer`, {
            fileIds: clipboard.fileIds,
            targetDir: currentDir,
            operation: clipboard.op,
            currentDir,
          });
          const count = clipboard.fileIds.length;
          const wasMove = clipboard.op === 'move';
          if (wasMove) clipboard = null;
          selectedIds.clear();
          toast(
            wasMove
              ? t(`Đã di chuyển ${count} mục tới ${currentDir}.`, `Moved ${count} item(s) into ${currentDir}.`)
              : t(`Đã sao chép ${count} mục tới ${currentDir}.`, `Copied ${count} item(s) into ${currentDir}.`),
          );
          await loadNodes();
        } catch (err) {
          toast(err.message, 'err');
        }
      });
    });

    document.getElementById('fm-move-modal-btn')?.addEventListener('click', () => {
      const ids = Array.from(selectedIds);
      if (!ids.length) return;
      openModal(t(`Sao chép / Di chuyển (${ids.length} mục)`, `Copy / Move (${ids.length} items)`), `
        <form id="fm-transfer-form">
          <div class="field">
            <label>${esc(t('Thao tác', 'Operation'))}</label>
            <select class="select" name="operation">
              <option value="move">${esc(t('Di chuyển tới thư mục đích (Move)', 'Move to target folder'))}</option>
              <option value="copy">${esc(t('Sao chép sang thư mục đích (Copy)', 'Copy to target folder'))}</option>
            </select>
          </div>
          <div class="field">
            <label>${esc(t('Thư mục đích (tương đối trong Website)', 'Target Directory (inside Website Root)'))}</label>
            <input class="input mono" name="targetDir" value="${esc(currentDir)}" placeholder="/backup" required />
          </div>
          <div class="row" style="justify-content:flex-end">
            <button type="submit" class="btn btn-primary" id="fm-transfer-sub">${esc(t('Thực hiện', 'Apply'))}</button>
          </div>
        </form>
      `, {
        onMount(body) {
          body.querySelector('#fm-transfer-form')?.addEventListener('submit', async (ev) => {
            ev.preventDefault();
            await withBusy(body.querySelector('#fm-transfer-sub'), async () => {
              const fd = new FormData(ev.target);
              try {
                await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/transfer`, {
                  fileIds: ids,
                  targetDir: String(fd.get('targetDir') || '/').trim(),
                  operation: String(fd.get('operation') || 'move'),
                  currentDir,
                });
                selectedIds.clear();
                closeModal();
                toast(t('Đã thực hiện sao chép/di chuyển thành công.', 'Completed file transfer successfully.'));
                await loadNodes();
              } catch (err) {
                toast(err.message, 'err');
              }
            });
          });
        },
      });
    });

    document.getElementById('fm-del-selected-btn')?.addEventListener('click', () => {
      const ids = Array.from(selectedIds);
      if (!ids.length) return;
      const btn = document.getElementById('fm-del-selected-btn');
      confirmAction(
        t('Xóa mục đã chọn', 'Delete Selected Items'),
        t(
          `Xác nhận xóa vĩnh viễn ${ids.length} tệp/thư mục đã chọn trên đĩa và cập nhật tức thời trạng thái Website?`,
          `Permanently delete ${ids.length} selected files/folders from disk and sync the live Website immediately?`,
        ),
        () => withBusy(btn, async () => {
          try {
            await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/delete-batch`, {
              fileIds: ids,
              dir: currentDir,
            });
            selectedIds.clear();
            toast(t(`Đã xóa vĩnh viễn ${ids.length} mục và đồng bộ Website.`, `Deleted ${ids.length} items and synced Website.`));
            await loadNodes();
          } catch (err) {
            toast(err.message, 'err');
          }
        }),
      );
    });

    document.getElementById('fm-wipe-all-btn')?.addEventListener('click', () => {
      const btn = document.getElementById('fm-wipe-all-btn');
      confirmAction(
        t('Dọn sạch toàn bộ mã nguồn Website', 'Wipe All Website Source Files'),
        t(
          `Xác nhận xóa TOÀN BỘ tệp mã nguồn, thư mục build (dist/.next/target) và .git trong ${baseWorkingDir}? Dịch vụ chạy nền (nếu có) sẽ dừng ngay lập tức.`,
          `Permanently wipe ALL source files, build artifacts (dist/.next/target), and .git inside ${baseWorkingDir}? Any running app daemon will stop immediately.`,
        ),
        () => withBusy(btn, async () => {
          try {
            await api('DELETE', `/api/files/${encodeURIComponent(selectedAppId)}`);
            currentDir = '/';
            selectedIds.clear();
            clipboard = null;
            toast(t(`Đã dọn sạch toàn bộ mã nguồn của ${activeApp?.domain || ''}.`, `Wiped all source files for ${activeApp?.domain || ''}.`));
            await loadNodes();
          } catch (err) {
            toast(err.message, 'err');
          }
        }),
      );
    });

    document.getElementById('fm-new-file')?.addEventListener('click', () => openCreateNodeModal('file'));
    document.getElementById('fm-new-dir')?.addEventListener('click', () => openCreateNodeModal('directory'));
    document.getElementById('fm-zero-node-btn')?.addEventListener('click', () => {
      if (activeApp) openZeroNodeModal(activeApp, () => loadNodes());
    });

    document.getElementById('fm-compress-btn')?.addEventListener('click', () => {
      openModal(t('Nén thư mục thành .zip', 'Compress Directory (.zip)'), `
        <form id="fm-comp-form">
          <div class="field"><label>${esc(t('Thư mục nguồn', 'Source Directory'))}</label><input class="input mono" name="sourceDir" value="${esc(currentDir)}" required /></div>
          <div class="field"><label>${esc(t('Tên file nén (.zip)', 'Archive Filename (.zip)'))}</label><input class="input mono" name="archiveName" value="backup-${new Date().toISOString().slice(0, 10)}.zip" required /></div>
          <div class="row" style="justify-content:flex-end"><button type="submit" class="btn btn-primary" id="fm-comp-sub">${esc(t('Nén ngay', 'Create .zip'))}</button></div>
        </form>
      `, {
        onMount(body) {
          body.querySelector('#fm-comp-form')?.addEventListener('submit', async (e) => {
            e.preventDefault();
            await withBusy(body.querySelector('#fm-comp-sub'), async () => {
              const fd = new FormData(e.target);
              try {
                await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/compress`, {
                  sourceDir: fd.get('sourceDir'),
                  archiveName: fd.get('archiveName'),
                });
                closeModal();
                toast(t('Đã tạo lưu trữ .zip thành công.', 'Created .zip archive successfully.'));
                await loadNodes();
              } catch (err) { toast(err.message, 'err'); }
            });
          });
        },
      });
    });

    document.getElementById('fm-remote-dl-btn')?.addEventListener('click', () => {
      openModal(t('Tải tệp từ URL công khai (SSRF Guard)', 'Remote URL Download (SSRF Guard)'), `
        <form id="fm-rdl-form">
          <div class="field"><label>${esc(t('URL (HTTP/HTTPS công khai)', 'Public HTTP/HTTPS URL'))}</label><input class="input mono" name="url" id="fm-rdl-url" placeholder="https://example.com/release.tar.gz" required /></div>
          <div class="field"><label>${esc(t('Tên tệp lưu lại', 'Save As Filename'))}</label><input class="input mono" name="fileName" id="fm-rdl-name" placeholder="release.tar.gz" required /></div>
          <div class="row" style="justify-content:flex-end"><button type="submit" class="btn btn-primary" id="fm-rdl-sub">${esc(t('Tải về máy chủ', 'Download to Server'))}</button></div>
        </form>
      `, {
        onMount(body) {
          const urlInp = body.querySelector('#fm-rdl-url');
          const nameInp = body.querySelector('#fm-rdl-name');
          urlInp?.addEventListener('input', () => {
            if (nameInp && !nameInp.dataset.touched) {
              try {
                const u = new URL(urlInp.value.trim());
                const last = u.pathname.split('/').filter(Boolean).pop();
                if (last) nameInp.value = last;
              } catch (_) {}
            }
          });
          nameInp?.addEventListener('input', () => { nameInp.dataset.touched = '1'; });
          body.querySelector('#fm-rdl-form')?.addEventListener('submit', async (e) => {
            e.preventDefault();
            await withBusy(body.querySelector('#fm-rdl-sub'), async () => {
              const fd = new FormData(e.target);
              try {
                await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/remote-download`, {
                  url: fd.get('url'),
                  parentDir: currentDir,
                  fileName: fd.get('fileName'),
                });
                closeModal();
                toast(t('Đã tải tệp về thư mục an toàn.', 'Downloaded remote file safely.'));
                await loadNodes();
              } catch (err) { toast(err.message, 'err'); }
            });
          });
        },
      });
    });

    document.getElementById('fm-chmod-btn')?.addEventListener('click', () => {
      const btn = document.getElementById('fm-chmod-btn');
      confirmAction(
        t('Chuẩn hóa quyền thư mục', 'Normalize Directory & File Permissions'),
        t('Áp dụng quyền tiêu chuẩn (0755 cho thư mục, 0644 cho tệp) cho toàn bộ website này?', 'Apply standard permissions (0755 for directories, 0644 for files) across this website?'),
        () => withBusy(btn, async () => {
          try {
            await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/batch-chmod`, {});
            toast(t('Đã chuẩn hóa quyền tệp/thư mục.', 'Normalized file & directory permissions.'));
            await loadNodes();
          } catch (err) { toast(err.message, 'err'); }
        }),
        false,
      );
    });

    document.getElementById('fm-upload-input')?.addEventListener('change', async (e) => {
      const files = e.target.files ? Array.from(e.target.files) : [];
      e.target.value = '';
      if (files.length) {
        await uploadMultipleFiles(files);
      }
    });

    // Per-row Download, Preview, Duplicate, Chmod, Edit, Rename, Extract, Delete
    container.querySelectorAll('[data-dl-file]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const node = nodeById.get(btn.dataset.dlFile);
        if (node) downloadSingleFile(node);
      });
    });

    container.querySelectorAll('[data-preview-file]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const node = nodeById.get(btn.dataset.previewFile);
        if (node) previewImageNode(node);
      });
    });

    container.querySelectorAll('[data-dup-file]').forEach((btn) => {
      btn.addEventListener('click', () => withBusy(btn, async () => {
        try {
          await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/transfer`, {
            fileIds: [btn.dataset.dupFile],
            targetDir: currentDir,
            operation: 'copy',
            currentDir,
          });
          toast(t('Đã tạo bản sao thành công.', 'Duplicated item successfully.'));
          await loadNodes();
        } catch (err) {
          toast(err.message, 'err');
        }
      }));
    });

    container.querySelectorAll('[data-chmod-file]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const fid = btn.dataset.chmodFile;
        const isDir = btn.dataset.isdir === '1';
        const fname = btn.dataset.name || '';
        const initOctal = String(btn.dataset.perms || (isDir ? '0755' : '0644')).padStart(4, '0').slice(-4);
        openChmodModal(fid, fname, initOctal, isDir);
      });
    });

    container.querySelectorAll('[data-edit-file]').forEach((btn) => {
      btn.addEventListener('click', () => withBusy(btn, async () => {
        try {
          const node = await api(
            'GET',
            `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(btn.dataset.editFile)}`,
            undefined,
            { noCache: true },
          );
          if (!node) return;
          openCodeEditorModal(node);
        } catch (err) {
          toast(err.message, 'err');
        }
      }));
    });

    container.querySelectorAll('[data-rename-file]').forEach((btn) => {
      btn.addEventListener('click', () => {
        openModal(`${t('Đổi tên:', 'Rename:')} ${btn.dataset.name}`, `
          <form id="fm-ren-form">
            <div class="field"><label>${esc(t('Tên mới', 'New Name'))}</label><input class="input mono" name="newName" value="${esc(btn.dataset.name)}" required /></div>
            <div class="row" style="justify-content:flex-end"><button type="submit" class="btn btn-primary" id="fm-ren-sub">${esc(t('Đổi tên', 'Rename'))}</button></div>
          </form>
        `, {
          onMount(body) {
            const inp = body.querySelector('input[name="newName"]');
            inp?.focus();
            inp?.select();
            body.querySelector('#fm-ren-form')?.addEventListener('submit', async (e) => {
              e.preventDefault();
              await withBusy(body.querySelector('#fm-ren-sub'), async () => {
                const newName = new FormData(e.target).get('newName');
                try {
                  await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(btn.dataset.renameFile)}/rename`, { newName });
                  closeModal({ force: true });
                  toast(t('Đã đổi tên thành công.', 'Renamed successfully.'));
                  await loadNodes();
                } catch (err) { toast(err.message, 'err'); }
              });
            });
          },
        });
      });
    });

    container.querySelectorAll('[data-extract-file]').forEach((btn) => {
      btn.addEventListener('click', () => withBusy(btn, async () => {
        try {
          await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(btn.dataset.extractFile)}/extract`, { targetDir: currentDir });
          toast(t('Đã giải nén lưu trữ an toàn.', 'Extracted archive safely.'));
          await loadNodes();
        } catch (err) {
          toast(err.message, 'err');
        }
      }));
    });

    container.querySelectorAll('[data-del-file]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const fileId = btn.dataset.delFile;
        const fileName = btn.dataset.name;
        confirmAction(
          t('Xóa tệp / thư mục', 'Delete File / Folder'),
          t(`Xác nhận xóa vĩnh viễn ${fileName} trên máy chủ và đồng bộ ngay với Website?`, `Permanently delete ${fileName} on disk and sync the Website immediately?`),
          () => withBusy(btn, async () => {
            try {
              await api('DELETE', `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(fileId)}`);
              selectedIds.delete(fileId);
              toast(t(`Đã xóa vĩnh viễn ${fileName}`, `Permanently deleted ${fileName}`));
              await loadNodes();
            } catch (err) {
              toast(err.message, 'err');
            }
          }),
        );
      });
    });
  }

  function openChmodModal(fileId, fileName, initOctal, isDir) {
    openModal(`${t('Phân quyền (Chmod):', 'Permissions (Chmod):')} ${fileName}`, `
      <form id="fm-chmod-single-form">
        <div class="fm-chmod-grid" style="margin-bottom:12px">
          <strong>${esc(t('Nhóm quyền', 'Scope'))}</strong>
          <strong>${esc(t('Đọc (4)', 'Read (4)'))}</strong>
          <strong>${esc(t('Ghi (2)', 'Write (2)'))}</strong>
          <strong>${esc(t('Thực thi (1)', 'Exec (1)'))}</strong>

          <span>${esc(t('Chủ sở hữu (Owner)', 'Owner'))}</span>
          <label><input type="checkbox" data-pbit="u4" /></label>
          <label><input type="checkbox" data-pbit="u2" /></label>
          <label><input type="checkbox" data-pbit="u1" /></label>

          <span>${esc(t('Nhóm (Group)', 'Group'))}</span>
          <label><input type="checkbox" data-pbit="g4" /></label>
          <label><input type="checkbox" data-pbit="g2" /></label>
          <label><input type="checkbox" data-pbit="g1" /></label>

          <span>${esc(t('Công khai (Public)', 'Public'))}</span>
          <label><input type="checkbox" data-pbit="o4" /></label>
          <label><input type="checkbox" data-pbit="o2" /></label>
          <label><input type="checkbox" data-pbit="o1" /></label>
        </div>
        <div class="field">
          <label>${esc(t('Mã Octal (ví dụ 0644, 0755, 0600)', 'Octal Mode (e.g. 0644, 0755, 0600)'))}</label>
          <input class="input mono" id="fm-chmod-octal" name="permissions" value="${esc(initOctal)}" pattern="^0?[0-7]{3}$" required />
        </div>
        ${isDir ? `
          <label class="row" style="margin:8px 0 12px;font-size:13px;cursor:pointer">
            <input type="checkbox" name="recursive" id="fm-chmod-rec" />
            <span>${esc(t('Áp dụng đệ quy cho toàn bộ tệp & thư mục bên trong', 'Apply recursively to all nested files and folders'))}</span>
          </label>
        ` : ''}
        <div class="row" style="justify-content:flex-end">
          <button type="submit" class="btn btn-primary" id="fm-chmod-single-sub">${esc(t('Lưu phân quyền', 'Save Permissions'))}</button>
        </div>
      </form>
    `, {
      onMount(body) {
        const octInp = body.querySelector('#fm-chmod-octal');
        const syncBoxesFromOctal = (octStr) => {
          const clean = String(octStr || '').replace(/^0/, '').padStart(3, '0').slice(-3);
          const [u, g, o] = clean.split('').map((d) => parseInt(d, 8) || 0);
          const map = { u, g, o };
          ['u', 'g', 'o'].forEach((role) => {
            [4, 2, 1].forEach((bit) => {
              const cb = body.querySelector(`[data-pbit="${role}${bit}"]`);
              if (cb) cb.checked = Boolean(map[role] & bit);
            });
          });
        };
        const syncOctalFromBoxes = () => {
          const calc = (role) => [4, 2, 1].reduce((acc, bit) => (
            acc + (body.querySelector(`[data-pbit="${role}${bit}"]`)?.checked ? bit : 0)
          ), 0);
          octInp.value = `0${calc('u')}${calc('g')}${calc('o')}`;
        };
        syncBoxesFromOctal(initOctal);
        body.querySelectorAll('[data-pbit]').forEach((cb) => cb.addEventListener('change', syncOctalFromBoxes));
        octInp?.addEventListener('input', () => syncBoxesFromOctal(octInp.value));

        body.querySelector('#fm-chmod-single-form')?.addEventListener('submit', async (ev) => {
          ev.preventDefault();
          await withBusy(body.querySelector('#fm-chmod-single-sub'), async () => {
            try {
              await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(fileId)}/chmod`, {
                permissions: octInp.value.trim(),
                recursive: Boolean(body.querySelector('#fm-chmod-rec')?.checked),
                dir: currentDir,
              });
              closeModal({ force: true });
              toast(t(`Đã cập nhật quyền ${octInp.value.trim()} cho ${fileName}.`, `Updated permissions ${octInp.value.trim()} on ${fileName}.`));
              await loadNodes();
            } catch (err) {
              toast(err.message, 'err');
            }
          });
        });
      },
    });
  }

  function openCodeEditorModal(node) {
    let fontSize = 12.5;
    let wrapLines = false;
    let isDirty = false;
    openModal(`${t('Trình sửa mã nguồn:', 'Code Editor:')} ${node.path}`, `
      <form id="fm-edit-form">
        <div class="row" style="justify-content:space-between;margin-bottom:8px;flex-wrap:wrap;gap:8px">
          <div class="row" style="gap:6px">
            <span class="meta-line mono" id="fm-edit-dirty">${esc(t('Đã đồng bộ', 'Saved'))}</span>
            <span>·</span>
            <span class="meta-line mono" id="fm-edit-stats"></span>
          </div>
          <div class="row" style="gap:6px">
            <label class="row" style="font-size:12px;gap:4px;cursor:pointer">
              <input type="checkbox" id="fm-edit-wrap" />
              <span>${esc(t('Xuống dòng tự động', 'Word Wrap'))}</span>
            </label>
            <button type="button" class="btn btn-sm mono" id="fm-font-dec">A-</button>
            <button type="button" class="btn btn-sm mono" id="fm-font-inc">A+</button>
            <input class="input mono" id="fm-edit-perms" value="${esc(node.permissions || '0644')}" title="Octal chmod" style="width:70px;min-height:30px;padding:3px 7px" />
          </div>
        </div>
        <div class="fm-code-wrap">
          <div class="fm-code-gutter" id="fm-code-gutter">1</div>
          <textarea class="fm-code-area" id="fm-code-area" name="content" spellcheck="false">${esc(node.content || '')}</textarea>
        </div>
        <div class="row" style="justify-content:space-between;margin-top:10px;flex-wrap:wrap">
          <span class="meta-line">${esc(t('Phím tắt: Ctrl+S / Cmd+S để lưu nhanh tại chỗ · Tab để thụt lề 2 dấu cách', 'Shortcuts: Ctrl+S / Cmd+S to quick-save in place · Tab inserts 2 spaces'))}</span>
          <div class="row" style="gap:8px">
            <button type="button" class="btn" id="fm-edit-save-stay">${esc(t('Lưu (Ctrl+S)', 'Save (Ctrl+S)'))}</button>
            <button type="submit" class="btn btn-primary" id="fm-edit-sub">${esc(t('Lưu & Đóng', 'Save & Close'))}</button>
          </div>
        </div>
      </form>
    `, {
      large: true,
      onMount(body) {
        const area = body.querySelector('#fm-code-area');
        const gutter = body.querySelector('#fm-code-gutter');
        const stats = body.querySelector('#fm-edit-stats');
        const dirtyEl = body.querySelector('#fm-edit-dirty');
        const permsInp = body.querySelector('#fm-edit-perms');

        const updateEditorMeta = () => {
          const val = area.value || '';
          const lines = val.split('\n').length;
          let nums = '';
          for (let i = 1; i <= lines; i += 1) nums += (i === lines ? `${i}` : `${i}\n`);
          gutter.textContent = nums;
          const byteLen = new TextEncoder().encode(val).length;
          stats.textContent = `${lines} lines · ${fmtBytes(byteLen)}`;
          dirtyEl.textContent = isDirty ? t('● Chưa lưu', '● Unsaved') : t('✓ Đã lưu', '✓ Saved');
          dirtyEl.className = isDirty ? 'st-warn mono' : 'st-ok mono';
          body.dataset.dirty = isDirty ? '1' : '';
        };
        updateEditorMeta();

        area.addEventListener('scroll', () => {
          gutter.scrollTop = area.scrollTop;
        });
        area.addEventListener('input', () => {
          isDirty = true;
          updateEditorMeta();
        });
        area.addEventListener('keydown', (ev) => {
          if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 's') {
            ev.preventDefault();
            body.querySelector('#fm-edit-save-stay')?.click();
            return;
          }
          if (ev.key === 'Tab') {
            ev.preventDefault();
            const start = area.selectionStart;
            const end = area.selectionEnd;
            area.value = `${area.value.slice(0, start)}  ${area.value.slice(end)}`;
            area.selectionStart = start + 2;
            area.selectionEnd = start + 2;
            isDirty = true;
            updateEditorMeta();
          }
        });

        body.querySelector('#fm-edit-wrap')?.addEventListener('change', (ev) => {
          wrapLines = ev.target.checked;
          area.classList.toggle('wrap-lines', wrapLines);
        });
        body.querySelector('#fm-font-dec')?.addEventListener('click', () => {
          fontSize = Math.max(10.5, fontSize - 1);
          area.style.fontSize = `${fontSize}px`;
          gutter.style.fontSize = `${fontSize}px`;
        });
        body.querySelector('#fm-font-inc')?.addEventListener('click', () => {
          fontSize = Math.min(18, fontSize + 1);
          area.style.fontSize = `${fontSize}px`;
          gutter.style.fontSize = `${fontSize}px`;
        });

        const performSave = async (closeAfter) => {
          await api('PUT', `/api/files/${encodeURIComponent(selectedAppId)}/${encodeURIComponent(node.id)}`, {
            content: area.value,
            permissions: permsInp?.value?.trim() || undefined,
          });
          isDirty = false;
          updateEditorMeta();
          toast(t(`Đã lưu ${node.name}`, `Saved ${node.name}`));
          if (closeAfter) {
            closeModal({ force: true });
            await loadNodes();
          }
        };

        body.querySelector('#fm-edit-save-stay')?.addEventListener('click', (ev) => {
          withBusy(ev.currentTarget, async () => {
            try { await performSave(false); } catch (err) { toast(err.message, 'err'); }
          });
        });

        body.querySelector('#fm-edit-form')?.addEventListener('submit', async (ev) => {
          ev.preventDefault();
          await withBusy(body.querySelector('#fm-edit-sub'), async () => {
            try { await performSave(true); } catch (err) { toast(err.message, 'err'); }
          });
        });
      },
    });
  }

  function openCreateNodeModal(nodeType) {
    openModal(nodeType === 'directory' ? t('Tạo thư mục mới', 'Create New Folder') : t('Tạo tệp mới', 'Create New File'), `
      <form id="fm-create-form">
        <div class="field">
          <label>${esc(nodeType === 'directory' ? t('Tên thư mục', 'Folder Name') : t('Tên tệp', 'File Name'))}</label>
          <input class="input mono" name="name" placeholder="${nodeType === 'directory' ? 'assets' : 'index.html'}" required />
        </div>
        ${nodeType === 'file' ? `<div class="field"><label>${esc(t('Nội dung ban đầu', 'Initial Content'))}</label><textarea class="textarea mono" name="content" style="min-height:180px"></textarea></div>` : ''}
        <div class="row" style="justify-content:flex-end">
          <button type="submit" class="btn btn-primary" id="fm-create-sub">${esc(t('Tạo mới', 'Create'))}</button>
        </div>
      </form>
    `, {
      onMount(body) {
        body.querySelector('input[name="name"]')?.focus();
        body.querySelector('#fm-create-form')?.addEventListener('submit', async (e) => {
          e.preventDefault();
          await withBusy(body.querySelector('#fm-create-sub'), async () => {
            const fd = new FormData(e.target);
            try {
              await api('POST', `/api/files/${encodeURIComponent(selectedAppId)}`, {
                name: String(fd.get('name') || '').trim(),
                parentDir: currentDir,
                type: nodeType,
                content: nodeType === 'file' ? String(fd.get('content') || '') : null,
              });
              closeModal({ force: true });
              toast(t('Đã tạo thành công.', 'Created successfully.'));
              await loadNodes();
            } catch (err) {
              toast(err.message, 'err');
            }
          });
        });
      },
    });
  }

  await loadNodes();
}

// ============================================================================
// 4. FPSQL & DATABASE (PURE-RUST STUDIO /FPDatabase/ + MYPHPADMIN + PGADMIN 4)
// ============================================================================
export async function renderDatabases(container, renderSeq = state.renderSeq) {
  let [dbs, mysqlCfg, officialPma, officialPga] = await Promise.all([
    api('GET', '/api/databases'),
    api('GET', '/api/databases/mysql-config').catch(() => null),
    api('GET', '/api/databases/phpmyadmin/status').catch(() => null),
    api('GET', '/api/databases/pgadmin/status').catch(() => null),
  ]);
  if (!isActiveRender(renderSeq, 'databases')) return;

  let activeDbTab = 'list';
  let studioDbId = Array.isArray(dbs) && dbs[0] ? dbs[0].id : '';
  let dbTabSeq = 0;

  function draw() {
    if (!isActiveRender(renderSeq, 'databases')) return;
    const selectedDbObj = (Array.isArray(dbs) ? dbs : []).find((d) => d.id === studioDbId) || null;
    const panelDbUrl = studioDbId
      ? `/FPDatabase/?db=${encodeURIComponent(studioDbId)}`
      : '/FPDatabase/';
    const officialPmaUrl = selectedDbObj?.name && !String(selectedDbObj?.engine || '').toLowerCase().includes('postgre')
      ? `/phpmyadmin/index.php?route=/database/structure&db=${encodeURIComponent(selectedDbObj.name)}`
      : '/phpmyadmin/';
    const officialPgaUrl = '/pgadmin/';

    const officialRunning = Boolean(officialPma?.running);
    const officialInstalled = Boolean(officialPma?.installed);
    const pmaVersion = officialPma?.version || '5.2.3';
    const pmaLabel = officialPma?.displayName || `Myphpadmin ${pmaVersion}`;

    const pgaRunning = Boolean(officialPga?.running);
    const pgaInstalled = Boolean(officialPga?.installed);
    const pgaLabel = officialPga?.displayName || 'pgAdmin 4';

    const pgDbs = (Array.isArray(dbs) ? dbs : []).filter((d) => String(d.engine || '').toLowerCase().includes('postgre'));

    container.innerHTML = `
      <div class="page-head">
        <div>
          <h1 class="page-title">FPSql &amp; Database</h1>
          <p class="page-desc">${t(
            `Tự động đồng bộ 2 chiều giữa <strong>FPSql &amp; Database</strong> (<code>/FPDatabase/</code>), <strong>${esc(pmaLabel)}</strong> (<code>/phpmyadmin/</code> · MariaDB/MySQL) và <strong>${esc(pgaLabel)}</strong> (<code>/pgadmin/</code> · PostgreSQL).`,
            `Two-way live synchronization across <strong>FPSql &amp; Database</strong> (<code>/FPDatabase/</code>), <strong>${esc(pmaLabel)}</strong> (<code>/phpmyadmin/</code> · MariaDB/MySQL), and <strong>${esc(pgaLabel)}</strong> (<code>/pgadmin/</code> · PostgreSQL).`,
          )}</p>
        </div>
        <div class="row">
          <div class="tabs">
            <button type="button" class="tab-btn ${activeDbTab === 'list' ? 'active' : ''}" id="db-tab-list">${esc(t('Danh sách DB', 'Databases'))} (${Array.isArray(dbs) ? dbs.length : 0})</button>
            <button type="button" class="tab-btn ${activeDbTab === 'studio' ? 'active' : ''}" id="db-tab-studio">FPSql &amp; Database (/FPDatabase/)</button>
            <button type="button" class="tab-btn ${activeDbTab === 'official' ? 'active' : ''}" id="db-tab-official">${esc(pmaLabel)} (/phpmyadmin/)</button>
            <button type="button" class="tab-btn ${activeDbTab === 'pgadmin' ? 'active' : ''}" id="db-tab-pgadmin">pgAdmin 4 (/pgadmin/)</button>
            <button type="button" class="tab-btn ${activeDbTab === 'config' ? 'active' : ''}" id="db-tab-config">${esc(t('Cấu hình SQL', 'SQL Config'))}</button>
          </div>
          <button type="button" class="btn btn-sm" id="db-sync-btn" title="${esc(t('Đồng bộ danh sách database giữa MariaDB, PostgreSQL, Myphpadmin, pgAdmin và FPSql', 'Sync live databases across MariaDB, PostgreSQL, Myphpadmin, pgAdmin, and FPSql'))}">${esc(t('Đồng bộ SQL', 'Sync SQL'))}</button>
          <a class="btn btn-sm" href="${esc(panelDbUrl)}" target="_blank" rel="noopener">/FPDatabase/ ↗</a>
          <a class="btn btn-sm" href="${esc(officialPmaUrl)}" target="_blank" rel="noopener">/phpmyadmin/ ↗</a>
          <a class="btn btn-sm" href="${esc(officialPgaUrl)}" target="_blank" rel="noopener">/pgadmin/ ↗</a>
          ${!officialRunning ? `<button type="button" class="btn btn-sm" id="db-install-official-pma">${esc(officialInstalled ? t(`Khởi động ${pmaLabel}`, `Start ${pmaLabel}`) : t(`Cài ${pmaLabel}`, `Install ${pmaLabel}`))}</button>` : ''}
          ${!pgaRunning ? `<button type="button" class="btn btn-sm" id="db-install-official-pga">${esc(pgaInstalled ? t('Khởi động pgAdmin 4', 'Start pgAdmin 4') : t('Clone pgAdmin 4', 'Clone pgAdmin 4'))}</button>` : ''}
          <button type="button" class="btn btn-primary" id="db-create-btn">+ ${esc(t('Tạo Database mới', 'Create Database'))}</button>
        </div>
      </div>

      ${capBannerHtml(['mariadb', 'postgresql'])}

      ${activeDbTab === 'list' ? `
        <section class="surface">
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr><th>${esc(t('Tên Database', 'Database Name'))}</th><th>${esc(t('Engine & Trạng thái', 'Engine & Status'))}</th><th>${esc(t('Tài khoản', 'Username'))}</th><th class="right">${esc(t('Kết nối / Bảng / Dung lượng', 'Conns / Tables / Size'))}</th><th class="right">${esc(t('Thao tác', 'Actions'))}</th></tr>
              </thead>
              <tbody>
                ${
                  Array.isArray(dbs) && dbs.length
                    ? dbs.map((d) => {
                      const tblCount = Array.isArray(d.tables) ? d.tables.length : 0;
                      const connStr = `${d.activeConnections ?? 0}/${d.maxConnections ?? 0}`;
                      const engLower = String(d.engine || '').toLowerCase();
                      const isPg = engLower.includes('postgre');
                      const isSqlite = engLower.includes('sqlite');
                      return `
                      <tr>
                        <td>
                          <div><strong class="mono">${esc(d.name)}</strong></div>
                          ${d.linkedAppName ? `<div class="meta-line"><span>Web: <strong class="mono">${esc(d.linkedAppName)}</strong></span></div>` : ''}
                        </td>
                        <td>
                          <div style="font-weight:500">${esc(d.engine)}</div>
                          <div class="meta-line" style="margin-top:3px"><span class="${badgeClass(d.status || 'online')}">${esc(d.status || 'online')}</span></div>
                        </td>
                        <td class="mono">${isSqlite ? '<span class="muted">local file</span>' : esc(d.username || '—')}</td>
                        <td class="right mono">${esc(connStr)} conn · ${esc(tblCount)} ${esc(t('bảng', 'tables'))} · ${Number(d.sizeMb || 0).toFixed(2)} MB</td>
                        <td class="right">
                          <div class="row" style="justify-content:flex-end">
                            <button type="button" class="btn btn-sm ${isSqlite ? 'btn-primary' : ''}" data-db-panel-studio="${esc(d.id)}" title="FPSql &amp; Database (/FPDatabase/)">FPSql</button>
                            ${isPg
                              ? `<button type="button" class="btn btn-sm btn-primary" data-db-pga="${esc(d.id)}" title="pgAdmin 4 (/pgadmin/)">pgAdmin 4</button>`
                              : (!isSqlite ? `<button type="button" class="btn btn-sm btn-primary" data-db-pma="${esc(d.id)}" title="${esc(pmaLabel)} (/phpmyadmin/)">${esc(pmaLabel)}</button>` : '')
                            }
                            <button type="button" class="btn btn-sm" data-db-sql="${esc(d.id)}" data-name="${esc(d.name)}">${esc(t('Chạy SQL', 'Run SQL'))}</button>
                            ${!isSqlite ? `<button type="button" class="btn btn-sm" data-db-pw="${esc(d.id)}" data-name="${esc(d.name)}">${esc(t('Đổi MK', 'Password'))}</button>` : ''}
                            <button type="button" class="btn btn-sm" data-db-export="${esc(d.id)}" data-name="${esc(d.name)}">${esc(t('Xuất .sql', 'Export .sql'))}</button>
                            <label class="btn btn-sm" style="cursor:pointer">
                              ${esc(t('Nhập .sql', 'Import .sql'))}
                              <input type="file" accept=".sql,.txt" hidden data-db-import="${esc(d.id)}" />
                            </label>
                            <button type="button" class="btn btn-sm btn-danger" data-db-del="${esc(d.id)}" data-name="${esc(d.name)}">${esc(t('Xóa', 'Delete'))}</button>
                          </div>
                        </td>
                      </tr>`;
                    }).join('')
                    : `<tr><td colspan="5" class="empty-state">${esc(t('Chưa có cơ sở dữ liệu nào. Bạn có thể tạo ngay MariaDB 11.4, PostgreSQL 17 hoặc SQLite 3 (WAL).', 'No databases yet. Create a MariaDB 11.4, PostgreSQL 17, or SQLite 3 (WAL) database right away.'))}</td></tr>`
                }
              </tbody>
            </table>
          </div>
        </section>
      ` : activeDbTab === 'studio' ? `
        <section class="surface" style="padding:12px">
          <div class="surface-head" style="margin-bottom:10px">
            <div class="row">
              <strong>FPSql &amp; Database — Pure-Rust SQL Studio</strong>
              <span class="meta-line mono">(/FPDatabase/)</span>
            </div>
            <div class="row">
              <select class="select" id="pma-db-picker" style="width:auto">
                <option value="">${esc(t('-- Chọn Database để nạp --', '-- Select Database --'))}</option>
                ${(Array.isArray(dbs) ? dbs : []).map((d) => `<option value="${esc(d.id)}" ${d.id === studioDbId ? 'selected' : ''}>${esc(d.name)} (${esc(d.engine)})</option>`).join('')}
              </select>
              <button type="button" class="btn btn-sm" id="switch-to-official-tab">⇄ ${esc(pmaLabel)}</button>
              <button type="button" class="btn btn-sm" id="switch-to-pgadmin-tab">⇄ pgAdmin 4</button>
              <a class="btn btn-sm btn-primary" href="${esc(panelDbUrl)}" target="_blank" rel="noopener">${esc(t('Mở toàn màn hình', 'Open Fullscreen'))}</a>
            </div>
          </div>
          <iframe id="fp-sql-iframe" src="${esc(panelDbUrl)}" allow="clipboard-read; clipboard-write" title="FPSql & Database Studio" style="width:100%;height:680px;border:1px solid var(--border);border-radius:10px;background:#090d16"></iframe>
        </section>
      ` : activeDbTab === 'official' ? `
        <section class="surface" style="padding:12px">
          <div class="surface-head" style="margin-bottom:10px">
            <div class="row">
              <strong>${esc(pmaLabel)} (phpmyadmin.net · MariaDB/MySQL)</strong>
              <span class="${officialRunning ? 'badge badge-ok' : 'badge badge-warn'} mono">${esc(officialRunning ? t('Đang chạy (/phpmyadmin/)', 'Running (/phpmyadmin/)') : (officialInstalled ? t('Đã cài · Chưa chạy', 'Installed · Stopped') : t('Chưa tải', 'Not Installed')))}</span>
            </div>
            <div class="row">
              <select class="select" id="pma-db-picker" style="width:auto">
                <option value="">${esc(t('-- Chọn Database MariaDB/MySQL --', '-- Select MariaDB/MySQL DB --'))}</option>
                ${(Array.isArray(dbs) ? dbs : []).filter((d) => !String(d.engine || '').toLowerCase().includes('postgre')).map((d) => `<option value="${esc(d.id)}" ${d.id === studioDbId ? 'selected' : ''}>${esc(d.name)} (${esc(d.engine)})</option>`).join('')}
              </select>
              <button type="button" class="btn btn-sm" id="db-reinstall-official-pma">${esc(officialRunning ? t('Làm mới dịch vụ', 'Refresh Service') : t(`Tải & Kích hoạt ${pmaLabel}`, `Install & Start ${pmaLabel}`))}</button>
              <button type="button" class="btn btn-sm" id="switch-to-panel-tab">⇄ FPSql &amp; Database</button>
              <a class="btn btn-sm btn-primary" href="${esc(officialPmaUrl)}" target="_blank" rel="noopener">${esc(t('Mở toàn màn hình', 'Open Fullscreen'))}</a>
            </div>
          </div>
          <iframe id="fp-sql-iframe" src="${esc(officialPmaUrl)}" allow="clipboard-read; clipboard-write" title="${esc(pmaLabel)}" style="width:100%;height:680px;border:1px solid var(--border);border-radius:10px;background:#090d16"></iframe>
        </section>
      ` : activeDbTab === 'pgadmin' ? `
        <section class="surface" style="padding:12px">
          <div class="surface-head" style="margin-bottom:10px">
            <div class="row">
              <strong>${esc(pgaLabel)} (PostgreSQL Studio · /pgadmin/)</strong>
              <span class="${pgaRunning ? 'badge badge-ok' : 'badge badge-warn'} mono">${esc(pgaRunning ? t('Đang chạy (/pgadmin/)', 'Running (/pgadmin/)') : (pgaInstalled ? t('Đã cài · Chưa chạy', 'Installed · Stopped') : t('Chưa clone / Cần đồng bộ', 'Not Cloned / Needs Sync')))}</span>
              <span class="meta-line mono">PostgreSQL DBs: ${pgDbs.length}</span>
            </div>
            <div class="row">
              <button type="button" class="btn btn-sm ${pgaRunning ? '' : 'btn-primary'}" id="db-reinstall-official-pga">${esc(pgaRunning ? t('Làm mới & Đồng bộ pgAdmin', 'Refresh & Sync pgAdmin') : (pgaInstalled ? t('Sửa lỗi & Khởi động pgAdmin 4', 'Repair & Start pgAdmin 4') : t('Clone & Kích hoạt pgAdmin 4 (1-Click)', 'Clone & Enable pgAdmin 4 (1-Click)')))}</button>
              <button type="button" class="btn btn-sm" id="switch-to-panel-tab">⇄ FPSql &amp; Database</button>
              <a class="btn btn-sm btn-primary" href="${esc(officialPgaUrl)}" target="_blank" rel="noopener">${esc(t('Mở toàn màn hình', 'Open Fullscreen'))}</a>
            </div>
          </div>
          <iframe id="fp-sql-iframe" src="${esc(officialPgaUrl)}" allow="clipboard-read; clipboard-write" title="${esc(pgaLabel)}" style="width:100%;height:680px;border:1px solid var(--border);border-radius:10px;background:#090d16"></iframe>
        </section>
      ` : `
        <section class="surface">
          <div class="surface-head">
            <h2 class="surface-title">${esc(t('Cấu hình MariaDB / MySQL (50-server.cnf) & Đường dẫn SQL', 'MariaDB / MySQL Configuration (50-server.cnf) & SQL Paths'))}</h2>
            <span class="meta-line mono">${esc(mysqlCfg?.mysqlVersion || 'MariaDB / MySQL')}</span>
          </div>
          <form id="mysql-cfg-form">
            <div class="form-grid" style="margin-bottom:12px">
              <div class="field">
                <label>${esc(t(`Đường dẫn truy cập ${pmaLabel}`, `${pmaLabel} Path`))}</label>
                <input class="input mono" name="pmaPath" value="${esc(mysqlCfg?.pmaPath || '/phpmyadmin')}" />
              </div>
              <div class="field">
                <label>${esc(t('Cổng Loopback Nội bộ (Nginx/FerrousX Proxy)', 'Internal Loopback Proxy Port'))}</label>
                <input class="input mono" name="pmaPort" type="number" value="${esc(mysqlCfg?.pmaPort || 888)}" />
              </div>
              <div class="field">
                <label>${esc(t('Giới hạn Upload / Import SQL (MB)', 'Max SQL Upload / Import (MB)'))}</label>
                <input class="input mono" name="pmaMaxUploadMb" type="number" min="1" max="512" value="${esc(mysqlCfg?.pmaMaxUploadMb || 64)}" />
              </div>
              <div class="field">
                <label>${esc(t('Socket MariaDB', 'MariaDB Socket'))}</label>
                <input class="input mono" value="${esc(mysqlCfg?.socketPath || '/run/mysqld/mysqld.sock')}" readonly />
              </div>
            </div>
            <div class="field">
              <label>${esc(t('Tệp cấu hình MariaDB trực tiếp', 'Live MariaDB Configuration'))} (<code>/etc/mysql/mariadb.conf.d/50-server.cnf</code>)</label>
              <textarea class="textarea mono" name="myCnfRaw" style="min-height:220px" placeholder="[mysqld]\nbind-address = 127.0.0.1\nport = 3306\nmax_connections = 200">${esc(mysqlCfg?.myCnfRaw || '')}</textarea>
            </div>
            <div class="row" style="justify-content:flex-end;margin-top:12px">
              <button type="submit" class="btn btn-primary" id="mysql-cfg-save">${esc(t('Lưu cấu hình & Reload MariaDB', 'Save Config & Reload MariaDB'))}</button>
            </div>
          </form>
        </section>
      `}
    `;

    const syncDatabasesNow = async (showToast = false, redraw = true, guardSeq = dbTabSeq) => {
      try {
        const [freshDbs, freshPma, freshPga] = await Promise.all([
          api('GET', '/api/databases', undefined, { noCache: true }),
          api('GET', '/api/databases/phpmyadmin/status', undefined, { noCache: true }).catch(() => officialPma),
          api('GET', '/api/databases/pgadmin/status', undefined, { noCache: true }).catch(() => officialPga),
        ]);
        if (!isActiveRender(renderSeq, 'databases') || guardSeq !== dbTabSeq) return;
        dbs = freshDbs;
        if (freshPma) officialPma = freshPma;
        if (freshPga) officialPga = freshPga;
        if (!studioDbId && Array.isArray(dbs) && dbs[0]) {
          studioDbId = dbs[0].id;
        }
        if (redraw) {
          draw();
        } else {
          const listBtn = document.getElementById('db-tab-list');
          if (listBtn) listBtn.textContent = `${t('Danh sách DB', 'Databases')} (${Array.isArray(dbs) ? dbs.length : 0})`;
          const picker = document.getElementById('pma-db-picker');
          if (picker) {
            const listForPicker = activeDbTab === 'official'
              ? (Array.isArray(dbs) ? dbs : []).filter((d) => !String(d.engine || '').toLowerCase().includes('postgre'))
              : (Array.isArray(dbs) ? dbs : []);
            const firstOpt = picker.querySelector('option[value=""]')?.outerHTML || `<option value="">${esc(t('-- Chọn Database --', '-- Select Database --'))}</option>`;
            picker.innerHTML = firstOpt + listForPicker.map((d) => `<option value="${esc(d.id)}" ${d.id === studioDbId ? 'selected' : ''}>${esc(d.name)} (${esc(d.engine)})</option>`).join('');
          }
        }
        if (showToast) {
          toast(t(
            `Đã đồng bộ 2 chiều ${Array.isArray(dbs) ? dbs.length : 0} cơ sở dữ liệu (MariaDB + PostgreSQL + FPSql).`,
            `Synchronized ${Array.isArray(dbs) ? dbs.length : 0} databases two-way across MariaDB, PostgreSQL, and FPSql.`,
          ));
        }
      } catch (err) {
        if (showToast) toast(err.message || t('Không thể đồng bộ SQL.', 'Failed to sync SQL databases.'), 'err');
      }
    };

    const switchDbTab = (nextTab) => {
      if (activeDbTab === nextTab) return;
      activeDbTab = nextTab;
      const mySeq = ++dbTabSeq;
      draw();
      if (nextTab === 'list') {
        syncDatabasesNow(false, true, mySeq);
      } else if (nextTab !== 'config') {
        syncDatabasesNow(false, false, mySeq);
      }
    };

    document.getElementById('fp-sql-iframe')?.addEventListener('load', () => {
      syncDatabasesNow(false, false, dbTabSeq);
    });

    document.getElementById('db-tab-list')?.addEventListener('click', () => switchDbTab('list'));
    document.getElementById('db-tab-studio')?.addEventListener('click', () => switchDbTab('studio'));
    document.getElementById('db-tab-official')?.addEventListener('click', () => switchDbTab('official'));
    document.getElementById('db-tab-pgadmin')?.addEventListener('click', () => switchDbTab('pgadmin'));
    document.getElementById('db-tab-config')?.addEventListener('click', () => switchDbTab('config'));
    document.getElementById('switch-to-official-tab')?.addEventListener('click', () => switchDbTab('official'));
    document.getElementById('switch-to-pgadmin-tab')?.addEventListener('click', () => switchDbTab('pgadmin'));
    document.getElementById('switch-to-panel-tab')?.addEventListener('click', () => switchDbTab('studio'));
    document.getElementById('db-sync-btn')?.addEventListener('click', (e) => {
      const mySeq = ++dbTabSeq;
      withBusy(e.currentTarget, () => syncDatabasesNow(true, activeDbTab === 'list', mySeq));
    });
    document.getElementById('pma-db-picker')?.addEventListener('change', (e) => {
      studioDbId = e.target.value;
      draw();
    });

    const handleInstallOfficialPma = (btn) => withBusy(btn, async () => {
      try {
        officialPma = await api('POST', '/api/databases/phpmyadmin/install', {}, { timeoutMs: 240000, keepAlive: true });
        const installedName = officialPma?.displayName || `Myphpadmin ${officialPma?.version || '5.2.3'}`;
        toast(t(`Đã cài đặt & khởi chạy ${installedName} tại /phpmyadmin/!`, `Installed & started ${installedName} at /phpmyadmin/!`));
        activeDbTab = 'official';
        ++dbTabSeq;
        draw();
      } catch (err) {
        toast(err.message || t(`Không thể cài đặt ${pmaLabel}.`, `Failed to install ${pmaLabel}.`), 'err');
      }
    });
    document.getElementById('db-install-official-pma')?.addEventListener('click', (e) => handleInstallOfficialPma(e.currentTarget));
    document.getElementById('db-reinstall-official-pma')?.addEventListener('click', (e) => handleInstallOfficialPma(e.currentTarget));

    const handleInstallOfficialPga = (btn) => withBusy(btn, async () => {
      try {
        toast(t('Đang clone pgAdmin 4 & cấu hình đồng bộ PostgreSQL (khoảng 30–90s lần đầu)…', 'Cloning pgAdmin 4 & configuring PostgreSQL sync (30–90s on first run)…'));
        officialPga = await api('POST', '/api/databases/pgadmin/install', {}, { timeoutMs: 360000, keepAlive: true });
        const installedName = officialPga?.displayName || 'pgAdmin 4';
        toast(t(`Đã clone & khởi chạy ${installedName} tại /pgadmin/!`, `Cloned & started ${installedName} at /pgadmin/!`));
        const mySeq = ++dbTabSeq;
        await syncDatabasesNow(false, false, mySeq);
        activeDbTab = 'pgadmin';
        draw();
      } catch (err) {
        toast(err.message || t('Không thể cài đặt pgAdmin 4.', 'Failed to install pgAdmin 4.'), 'err');
      }
    });
    document.getElementById('db-install-official-pga')?.addEventListener('click', (e) => handleInstallOfficialPga(e.currentTarget));
    document.getElementById('db-reinstall-official-pga')?.addEventListener('click', (e) => handleInstallOfficialPga(e.currentTarget));

    container.querySelectorAll('[data-db-panel-studio]').forEach((btn) => {
      btn.addEventListener('click', () => {
        studioDbId = btn.dataset.dbPanelStudio;
        switchDbTab('studio');
      });
    });

    container.querySelectorAll('[data-db-pma]').forEach((btn) => {
      btn.addEventListener('click', () => {
        studioDbId = btn.dataset.dbPma;
        switchDbTab('official');
      });
    });

    container.querySelectorAll('[data-db-pga]').forEach((btn) => {
      btn.addEventListener('click', () => {
        studioDbId = btn.dataset.dbPga;
        switchDbTab('pgadmin');
      });
    });

    document.getElementById('mysql-cfg-form')?.addEventListener('submit', async (e) => {
      e.preventDefault();
      const sub = document.getElementById('mysql-cfg-save');
      await withBusy(sub, async () => {
        const fd = new FormData(e.target);
        try {
          await api('PUT', '/api/databases/mysql-config', {
            pmaPath: String(fd.get('pmaPath') || '/phpmyadmin').trim(),
            pmaPort: Number(fd.get('pmaPort') || 888),
            pmaMaxUploadMb: Number(fd.get('pmaMaxUploadMb') || 64),
            myCnfRaw: String(fd.get('myCnfRaw') || ''),
          });
          toast(t('Đã lưu cấu hình SQL.', 'Saved SQL configuration.'));
          await renderDatabases(container);
        } catch (err) {
          toast(err.message, 'err');
        }
      });
    });

    bindDatabaseRowActions();
  }

  function bindDatabaseRowActions() {
    document.getElementById('db-create-btn')?.addEventListener('click', () => {
      openModal('Tạo cơ sở dữ liệu SQL mới', `
        <form id="db-create-form">
          <div class="form-grid">
            <div class="field">
              <label>Tên Database</label>
              <input class="input mono" name="name" placeholder="app_prod_db" required />
            </div>
            <div class="field">
              <label>Hệ quản trị SQL</label>
              <select class="select" name="engine" id="db-create-engine">
                <option value="MariaDB 11.4" selected>MariaDB 11.4 (MySQL · Đồng bộ Myphpadmin)</option>
                <option value="PostgreSQL 17">PostgreSQL 17 (Đồng bộ pgAdmin 4)</option>
                <option value="SQLite 3 (WAL · Pure Rust)">SQLite 3 (WAL · Pure Rust)</option>
              </select>
            </div>
            <div class="field" id="db-create-user-field">
              <label>Tài khoản DB (để trống = tự đặt theo tên DB)</label>
              <input class="input mono" name="username" placeholder="app_usr" />
            </div>
            <div class="field" id="db-create-pw-field">
              <label>Mật khẩu (để trống = tự sinh)</label>
              <input class="input mono" name="password" type="password" />
            </div>
          </div>
          <div class="row" style="justify-content:flex-end;margin-top:12px">
            <button type="submit" class="btn btn-primary" id="db-create-sub">Tạo Database</button>
          </div>
        </form>
      `, {
        onMount(body) {
          const engSel = body.querySelector('#db-create-engine');
          const uField = body.querySelector('#db-create-user-field');
          const pField = body.querySelector('#db-create-pw-field');
          const syncSqlAuthFields = () => {
            const isSqlite = String(engSel?.value || '').toLowerCase().includes('sqlite');
            if (uField) uField.style.display = isSqlite ? 'none' : '';
            if (pField) pField.style.display = isSqlite ? 'none' : '';
          };
          engSel?.addEventListener('change', syncSqlAuthFields);
          syncSqlAuthFields();

          body.querySelector('input[name="name"]')?.focus();
          body.querySelector('#db-create-form')?.addEventListener('submit', async (e) => {
            e.preventDefault();
            await withBusy(body.querySelector('#db-create-sub'), async () => {
              const fd = new FormData(e.target);
              const engine = String(fd.get('engine') || 'MariaDB 11.4');
              const isSqlite = engine.toLowerCase().includes('sqlite');
              const dbName = String(fd.get('name') || '').trim();
              const rawUser = String(fd.get('username') || '').trim();
              const defaultCollation = engine.toLowerCase().includes('mariadb') || engine.toLowerCase().includes('mysql')
                ? 'utf8mb4_unicode_ci'
                : (engine.toLowerCase().includes('postgres') ? 'en_US.UTF-8' : 'UTF-8');
              try {
                await api('POST', '/api/databases', {
                  name: dbName,
                  engine,
                  username: isSqlite ? '' : (rawUser || dbName.slice(0, 28)),
                  password: isSqlite ? null : (String(fd.get('password') || '').trim() || null),
                  collation: defaultCollation,
                  linkedAppId: '',
                }, { timeoutMs: 180000, keepAlive: true });
                closeModal({ force: true });
                toast('Đã tạo database mới.');
                await renderDatabases(container);
              } catch (err) {
                toast(err.message, 'err');
              }
            });
          });
        },
      });
    });

    container.querySelectorAll('[data-db-sql]').forEach((btn) => {
      btn.addEventListener('click', () => {
        openModal(`SQL Console — ${btn.dataset.name}`, `
          <form id="sql-run-form">
            <div class="field">
              <label>Câu lệnh SQL</label>
              <textarea class="textarea" name="query" placeholder="SELECT 1;"></textarea>
            </div>
            <div class="row" style="justify-content:flex-end;margin-bottom:12px">
              <button type="submit" class="btn btn-primary" id="sql-run-sub">Thực thi SQL</button>
            </div>
          </form>
          <div id="sql-result-box"></div>
        `, {
          large: true,
          onMount(body) {
            body.querySelector('#sql-run-form')?.addEventListener('submit', async (e) => {
              e.preventDefault();
              await withBusy(body.querySelector('#sql-run-sub'), async () => {
                const query = body.querySelector('textarea[name="query"]').value;
                const out = body.querySelector('#sql-result-box');
                out.innerHTML = '<div class="empty-state">Đang thực thi…</div>';
                try {
                  const res = await api('POST', `/api/databases/${encodeURIComponent(btn.dataset.dbSql)}/query`, { query });
                  const cols = res.columns || [];
                  const rows = res.rows || [];
                  out.innerHTML = `
                    <div class="meta-line" style="margin-bottom:8px">
                      <span class="${res.success ? 'badge badge-ok' : 'badge badge-err'}">${esc(res.commandTag || 'OK')}</span>
                      <span>·</span>
                      <span class="mono">${Number(res.executionTimeMs || 0).toFixed(2)} ms</span>
                      <span>·</span>
                      <span class="mono">${rows.length} dòng</span>
                    </div>
                    ${cols.length ? `
                      <div class="table-wrap">
                        <table class="data-table">
                          <thead><tr>${cols.map((c) => `<th class="mono">${esc(c)}</th>`).join('')}</tr></thead>
                          <tbody>${rows.map((r) => `<tr>${cols.map((c) => `<td class="mono">${esc(r[c] ?? 'NULL')}</td>`).join('')}</tr>`).join('')}</tbody>
                        </table>
                      </div>
                    ` : '<div class="empty-state">Thực thi thành công (không có tập kết quả trả về).</div>'}
                  `;
                } catch (err) {
                  out.innerHTML = `<div class="alert-err">${esc(err.message)}</div>`;
                }
              });
            });
          },
        });
      });
    });

    container.querySelectorAll('[data-db-export]').forEach((btn) => {
      btn.addEventListener('click', () => withBusy(btn, async () => {
        try {
          const blob = await api('GET', `/api/databases/${encodeURIComponent(btn.dataset.dbExport)}/export?download=1`, undefined, { responseType: 'blob' });
          const url = URL.createObjectURL(blob);
          const a = document.createElement('a');
          a.href = url;
          a.download = `${btn.dataset.name}.sql`;
          a.click();
          setTimeout(() => URL.revokeObjectURL(url), 3000);
          toast(`Đã tải bản sao lưu ${btn.dataset.name}.sql`);
        } catch (err) {
          toast(err.message, 'err');
        }
      }));
    });

    container.querySelectorAll('[data-db-import]').forEach((input) => {
      input.addEventListener('change', async (e) => {
        const file = e.target.files?.[0];
        e.target.value = '';
        if (!file) return;
        try {
          const text = await file.text();
          await api('POST', `/api/databases/${encodeURIComponent(input.dataset.dbImport)}/import`, text, { rawBody: true, contentType: 'application/sql' });
          toast(`Đã nhập tệp ${file.name} thành công.`);
          await renderDatabases(container);
        } catch (err) {
          toast(err.message, 'err');
        }
      });
    });

    container.querySelectorAll('[data-db-pw]').forEach((btn) => {
      btn.addEventListener('click', () => {
        openModal(`Đổi mật khẩu Database — ${btn.dataset.name}`, `
          <form id="db-pw-form">
            <div class="field">
              <label>Mật khẩu mới (tối thiểu 8 ký tự)</label>
              <input class="input mono" name="password" type="password" minlength="8" required />
            </div>
            <div class="row" style="justify-content:flex-end">
              <button type="submit" class="btn btn-primary" id="db-pw-sub">Cập nhật mật khẩu</button>
            </div>
          </form>
        `, {
          onMount(body) {
            body.querySelector('input[name="password"]')?.focus();
            body.querySelector('#db-pw-form')?.addEventListener('submit', async (e) => {
              e.preventDefault();
              await withBusy(body.querySelector('#db-pw-sub'), async () => {
                const password = String(new FormData(e.target).get('password') || '');
                try {
                  await api('PUT', `/api/databases/${encodeURIComponent(btn.dataset.dbPw)}/password`, { password });
                  closeModal({ force: true });
                  toast(`Đã cập nhật mật khẩu cho ${btn.dataset.name}.`);
                } catch (err) {
                  toast(err.message, 'err');
                }
              });
            });
          },
        });
      });
    });

    container.querySelectorAll('[data-db-del]').forEach((btn) => {
      btn.addEventListener('click', () => {
        confirmAction('Xóa Database', `Xác nhận xóa vĩnh viễn database ${btn.dataset.name}? Dữ liệu sẽ không thể khôi phục.`, () => withBusy(btn, async () => {
          try {
            await api('DELETE', `/api/databases/${encodeURIComponent(btn.dataset.dbDel)}`);
            toast(`Đã xóa database ${btn.dataset.name}`);
            await renderDatabases(container);
          } catch (err) {
            toast(err.message, 'err');
          }
        }));
      });
    });
  }

  draw();
}
