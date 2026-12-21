let token = localStorage.getItem('rfo_admin_token') || '';
let catalog = { weapons: [], vehicles: [] };
let lastOnline = [];

async function loadCatalog() {
  try {
    const res = await fetch('/catalog.json');
    catalog = await res.json();
    renderCatalog();
  } catch (e) {
    console.error('catalog load failed', e);
  }
}

const loginScreen = document.getElementById('login-screen');
const appScreen = document.getElementById('app');
const loginErr = document.getElementById('login-err');

function showApp() {
  loginScreen.classList.add('hidden');
  appScreen.classList.remove('hidden');
  refreshAll();
}

function showLogin(msg = '') {
  token = '';
  localStorage.removeItem('rfo_admin_token');
  appScreen.classList.add('hidden');
  loginScreen.classList.remove('hidden');
  loginErr.textContent = msg;
}

let toastTimer = 0;
function toast(msg) {
  const box = document.getElementById('toast');
  box.textContent = msg;
  box.classList.remove('hidden');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => box.classList.add('hidden'), 4000);
}

async function api(path, opts = {}) {
  const headers = Object.assign({ 'Content-Type': 'application/json' }, opts.headers || {});
  if (token) headers['Authorization'] = `Bearer ${token}`;
  const res = await fetch(path, Object.assign({}, opts, { headers }));
  if (res.status === 401) {
    showLogin('انتهت الجلسة أو كلمة المرور غير صحيحة');
    throw new Error('Unauthorized');
  }
  const data = await res.json();
  if (!res.ok || data.ok === false) toast(data.error || 'تعذر تنفيذ العملية');
  return data;
}

document.getElementById('login-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  loginErr.textContent = '';
  const password = document.getElementById('admin-pass').value;
  try {
    const res = await fetch('/api/admin/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ password }),
    });
    const data = await res.json();
    if (!res.ok || !data.token) {
      loginErr.textContent = data.error || 'كلمة المرور غير صحيحة';
      return;
    }
    token = data.token;
    localStorage.setItem('rfo_admin_token', token);
    showApp();
  } catch {
    loginErr.textContent = 'تعذر الاتصال بالسيرفر';
  }
});

document.getElementById('logout-btn').addEventListener('click', async () => {
  if (token) {
    try {
      await fetch('/api/admin/logout', {
        method: 'POST',
        headers: { 'Authorization': `Bearer ${token}` },
      });
    } catch {}
  }
  showLogin();
});

document.querySelectorAll('.nav-btn').forEach(btn => {
  btn.addEventListener('click', () => {
    document.querySelectorAll('.nav-btn').forEach(b => b.classList.remove('active'));
    document.querySelectorAll('.tab').forEach(t => t.classList.remove('active'));
    btn.classList.add('active');
    document.getElementById('tab-' + btn.dataset.tab).classList.add('active');
  });
});

async function refreshAll() {
  if (!token) return;
  try {
    const data = await api('/api/admin/overview');
    document.getElementById('pill-uptime').textContent = `Uptime: ${data.uptime_secs}s`;
    const dbPill = document.getElementById('pill-db');
    dbPill.textContent = data.mariadb_connected ? 'MariaDB: متصل' : 'MariaDB: غير متصل';
    dbPill.classList.toggle('ok', data.mariadb_connected);

    document.getElementById('k-online').textContent = `${data.online.length} / ${data.max_players}`;
    document.getElementById('k-players').textContent = data.stats.total_players;
    document.getElementById('k-sessions').textContent = data.stats.total_sessions;
    document.getElementById('k-bans').textContent = data.stats.active_bans;

    lastOnline = data.online || [];
    const spSel = document.getElementById('spawner-player');
    if (spSel) {
      const prev = spSel.value;
      spSel.innerHTML = lastOnline.length
        ? lastOnline.map(p => `<option value="${esc(p.id)}">${esc(p.name)} (${esc(p.role || 'player')})</option>`).join('')
        : '<option value="">لا يوجد لاعبون متصلون</option>';
      if (prev && lastOnline.some(p => p.id === prev)) spSel.value = prev;
    }

    const onlineTbody = document.getElementById('online-tbody');
    const editingOnline = document.activeElement && onlineTbody.contains(document.activeElement);
    if (!editingOnline) {
      onlineTbody.innerHTML = data.online.length ? data.online.map(p => `
        <tr>
          <td data-label="الاسم"><strong>${esc(p.name)}</strong></td>
          <td data-label="الرول">
            <select class="role-select" data-name="${esc(p.name)}">
              ${['player','vip','moderator','admin'].map(r => `<option value="${r}" ${p.role===r?'selected':''}>${r}</option>`).join('')}
            </select>
          </td>
          <td data-label="IP" class="mono">${esc(p.ip)}</td>
          <td data-label="الإحداثيات" class="mono">${p.state.pos.x.toFixed(1)}, ${p.state.pos.y.toFixed(1)}, ${p.state.pos.z.toFixed(1)}</td>
          <td data-label="الصحة">${p.state.health.toFixed(0)}%</td>
          <td data-label="إجراءات">
            <button class="btn-outline btn-sm" data-act="kick" data-id="${esc(p.id)}" data-name="${esc(p.name)}">طرد</button>
            <button class="btn-danger btn-sm" data-act="ban" data-id="${esc(p.id)}" data-name="${esc(p.name)}">حظر</button>
          </td>
        </tr>
      `).join('') : '<tr><td colspan="6" class="empty">لا يوجد لاعبون متصلون</td></tr>';
    }

    const bansTbody = document.getElementById('bans-tbody');
    bansTbody.innerHTML = data.bans.length ? data.bans.map(b => `
      <tr>
        <td data-label="#">${esc(b.id)}</td>
        <td data-label="الاسم">${esc(b.player_name)}</td>
        <td data-label="IP" class="mono">${esc(b.ip_addr)}</td>
        <td data-label="السبب">${esc(b.reason)}</td>
        <td data-label="التاريخ" class="mono">${esc(b.created_at)}</td>
        <td data-label="إجراء"><button class="btn-outline btn-sm" data-act="unban" data-ban-id="${esc(b.id)}">فك الحظر</button></td>
      </tr>
    `).join('') : '<tr><td colspan="6" class="empty">لا توجد حالات حظر</td></tr>';

    const histTbody = document.getElementById('history-tbody');
    if (!histTbody.contains(document.activeElement)) histTbody.innerHTML = data.history.length ? data.history.map(h => `
      <tr>
        <td data-label="الاسم">${esc(h.name)}</td>
        <td data-label="الرول"><span class="pill ${h.role==='admin'?'ok':''}">${esc(h.role || 'player')}</span></td>
        <td data-label="آخر IP" class="mono">${esc(h.last_ip)}</td>
        <td data-label="عدد الدخول">${esc(h.joins)}</td>
        <td data-label="آخر ظهور" class="mono">${esc(h.last_seen)}</td>
        <td data-label="تعديل الرول">
          <select class="role-select" data-name="${esc(h.name)}">
            ${['player','vip','moderator','admin'].map(r => `<option value="${r}" ${h.role===r?'selected':''}>${r}</option>`).join('')}
          </select>
        </td>
      </tr>
    `).join('') : '<tr><td colspan="6" class="empty">لا توجد سجلات</td></tr>';

    const cbox = document.getElementById('console-box');
    const atBottom = cbox.scrollTop + cbox.clientHeight >= cbox.scrollHeight - 24;
    cbox.textContent = data.logs.join('\n');
    if (atBottom) cbox.scrollTop = cbox.scrollHeight;

    document.getElementById('lua-list').innerHTML = data.lua_scripts.length
      ? data.lua_scripts.map(s => `<li>${esc(s)}</li>`).join('')
      : '<li>لا توجد سكربتات</li>';
  } catch (e) {
    console.error(e);
  }
}

window.kickPlayer = async (id, name) => {
  const reason = prompt(`سبب طرد ${name}:`, 'Kicked by admin');
  if (reason === null) return;
  await api('/api/admin/kick', { method: 'POST', body: JSON.stringify({ id, reason }) });
  refreshAll();
};

window.banPlayer = async (id, name) => {
  const reason = prompt(`سبب حظر ${name}:`, 'Banned by admin');
  if (reason === null) return;
  await api('/api/admin/ban', { method: 'POST', body: JSON.stringify({ id, reason }) });
  refreshAll();
};

window.unban = async (id) => {
  await api('/api/admin/unban', { method: 'POST', body: JSON.stringify({ id }) });
  refreshAll();
};

document.getElementById('announce-btn').addEventListener('click', async () => {
  const inp = document.getElementById('announce-input');
  if (!inp.value.trim()) return;
  await api('/api/admin/announce', { method: 'POST', body: JSON.stringify({ text: inp.value.trim() }) });
  inp.value = '';
  refreshAll();
});

const reloadLua = async () => {
  await api('/api/admin/reload-lua', { method: 'POST', body: '{}' });
  refreshAll();
};
document.getElementById('reload-lua-btn').addEventListener('click', reloadLua);
document.getElementById('reload-lua-btn2').addEventListener('click', reloadLua);
document.getElementById('refresh-btn').addEventListener('click', refreshAll);

document.getElementById('cmd-btn').addEventListener('click', async () => {
  const inp = document.getElementById('cmd-input');
  const cmd = inp.value.trim();
  if (!cmd) return;
  if (cmd === 'reload_lua') {
    await reloadLua();
  } else {
    const text = cmd.startsWith('say ') ? cmd.slice(4) : cmd;
    await api('/api/admin/announce', { method: 'POST', body: JSON.stringify({ text }) });
  }
  inp.value = '';
  refreshAll();
});

function esc(s) {
  return String(s).replace(/[&<>"']/g, c => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
  }[c]));
}

window.setRole = async (name, role) => {
  await api('/api/admin/set-role', { method: 'POST', body: JSON.stringify({ name, role }) });
  refreshAll();
};

window.sendAction = async (kind, hash, label) => {
  const id = document.getElementById('spawner-player')?.value;
  if (!id) {
    alert('اختر لاعباً متصلاً أولاً');
    return;
  }
  await api('/api/admin/player-action', {
    method: 'POST',
    body: JSON.stringify({ id, kind, hash, label }),
  });
  refreshAll();
};

function renderCatalog() {
  const wq = (document.getElementById('weapon-search')?.value || '').toLowerCase();
  const vq = (document.getElementById('vehicle-search')?.value || '').toLowerCase();
  const wGrid = document.getElementById('weapons-grid');
  const vGrid = document.getElementById('vehicles-grid');
  if (wGrid) {
    const items = catalog.weapons.filter(w => !wq || w.name.toLowerCase().includes(wq) || w.cat.toLowerCase().includes(wq)).slice(0, 60);
    wGrid.innerHTML = items.map(w => `
      <div class="item">
        <div><strong>${esc(w.name)}</strong><br><small class="mono">${esc(w.cat)}</small></div>
        <button class="btn-primary btn-sm" data-act="spawn-item" data-kind="give_weapon" data-hash="${esc(w.hash_hex || String(w.hash))}" data-label="${esc(w.name)}">إعطاء</button>
      </div>
    `).join('');
  }
  if (vGrid) {
    const items = catalog.vehicles.filter(v => !vq || v.name.toLowerCase().includes(vq) || v.cat.toLowerCase().includes(vq) || v.model.toLowerCase().includes(vq)).slice(0, 60);
    vGrid.innerHTML = items.map(v => `
      <div class="item">
        <div><strong>${esc(v.name)}</strong><br><small class="mono">${esc(v.cat)} • ${esc(v.model)}</small></div>
        <button class="btn-primary btn-sm" data-act="spawn-item" data-kind="spawn_vehicle" data-hash="${esc(v.hash_hex || String(v.hash))}" data-label="${esc(v.name)}">رسبنة</button>
      </div>
    `).join('');
  }
}

document.addEventListener('click', (e) => {
  const btn = e.target.closest('button[data-act]');
  if (!btn) return;
  const act = btn.dataset.act;
  if (act === 'kick') window.kickPlayer(btn.dataset.id, btn.dataset.name);
  else if (act === 'ban') window.banPlayer(btn.dataset.id, btn.dataset.name);
  else if (act === 'unban') window.unban(Number(btn.dataset.banId));
  else if (act === 'spawn-item') window.sendAction(btn.dataset.kind, btn.dataset.hash, btn.dataset.label);
});

document.addEventListener('change', (e) => {
  const sel = e.target.closest('select.role-select');
  if (!sel) return;
  window.setRole(sel.dataset.name, sel.value);
});

document.getElementById('weapon-search')?.addEventListener('input', renderCatalog);
document.getElementById('vehicle-search')?.addEventListener('input', renderCatalog);
document.getElementById('give-safe-loadout-btn')?.addEventListener('click', () => sendAction('give_safe_loadout', '0x0', 'Tactical Safe Loadout'));
document.getElementById('heal-fix-btn')?.addEventListener('click', () => sendAction('heal_fix', '0x0', 'Fix & Heal Character'));
document.getElementById('safe-respawn-btn')?.addEventListener('click', () => sendAction('safe_respawn', '0x0', 'Safe Respawn'));

loadCatalog();
if (token) showApp();
setInterval(() => { if (token) refreshAll(); }, 2000);
