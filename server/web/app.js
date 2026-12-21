let landmarks = [];
let bounds = { minX: -10000, maxX: 3500, minY: -5000, maxY: 7000 };

async function loadLandmarks() {
  try {
    const res = await fetch('/landmarks.json');
    landmarks = await res.json();
    if (landmarks.length > 0) {
      let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
      for (const l of landmarks) {
        if (l.x < minX) minX = l.x;
        if (l.x > maxX) maxX = l.x;
        if (l.y < minY) minY = l.y;
        if (l.y > maxY) maxY = l.y;
      }
      bounds = { minX: minX - 400, maxX: maxX + 400, minY: minY - 400, maxY: maxY + 400 };
    }
    const badge = document.getElementById('lm-badge');
    badge.textContent = `المعالم: ${landmarks.length}`;
    badge.classList.toggle('ok', landmarks.length > 0);
  } catch (e) {
    console.error('landmarks load failed', e);
  }
}

function nearestLandmark(x, y) {
  if (!landmarks.length || (x === 0 && y === 0)) return '—';
  let best = null;
  let bestD2 = Infinity;
  for (const l of landmarks) {
    const dx = x - l.x;
    const dy = y - l.y;
    const d2 = dx * dx + dy * dy;
    if (d2 < bestD2) {
      bestD2 = d2;
      best = l;
    }
  }
  if (!best) return '—';
  const dist = Math.round(Math.sqrt(bestD2));
  return `${best.n} (${best.d}) • ${dist}m`;
}

function drawRadar(players) {
  const canvas = document.getElementById('radar');
  if (!canvas) return;
  const ctx = canvas.getContext('2d');
  const w = canvas.width;
  const h = canvas.height;

  ctx.fillStyle = '#090c12';
  ctx.fillRect(0, 0, w, h);

  // Subtle grid
  ctx.strokeStyle = 'rgba(255,255,255,0.04)';
  ctx.lineWidth = 1;
  for (let gx = 0; gx < w; gx += 80) {
    ctx.beginPath(); ctx.moveTo(gx, 0); ctx.lineTo(gx, h); ctx.stroke();
  }
  for (let gy = 0; gy < h; gy += 80) {
    ctx.beginPath(); ctx.moveTo(0, gy); ctx.lineTo(w, gy); ctx.stroke();
  }

  const mapX = x => ((x - bounds.minX) / (bounds.maxX - bounds.minX)) * (w - 40) + 20;
  const mapY = y => h - (((y - bounds.minY) / (bounds.maxY - bounds.minY)) * (h - 40) + 20);

  // Draw extracted Leonida / Vice City landmarks
  ctx.fillStyle = 'rgba(139, 149, 168, 0.32)';
  for (const l of landmarks) {
    ctx.fillRect(mapX(l.x), mapY(l.y), 2, 2);
  }

  // Draw live players
  for (const p of players) {
    const px = mapX(p.pos.x);
    const py = mapY(p.pos.y);

    ctx.beginPath();
    ctx.arc(px, py, 6, 0, Math.PI * 2);
    ctx.fillStyle = p.in_vehicle ? '#3498db' : '#ff6b2b';
    ctx.fill();
    ctx.strokeStyle = '#ffffff';
    ctx.lineWidth = 1.5;
    ctx.stroke();

    // Heading indicator
    const rad = (-p.heading + 90) * Math.PI / 180;
    ctx.beginPath();
    ctx.moveTo(px, py);
    ctx.lineTo(px + Math.cos(rad) * 14, py - Math.sin(rad) * 14);
    ctx.strokeStyle = '#2ecc71';
    ctx.lineWidth = 2;
    ctx.stroke();

    ctx.fillStyle = '#e6ebf5';
    ctx.font = 'bold 12px Segoe UI, sans-serif';
    ctx.fillText(p.name, px + 10, py + 4);
  }
}

async function refreshStatus() {
  try {
    const res = await fetch('/api/status');
    const data = await res.json();

    document.getElementById('player-count').textContent = `${data.players.length} / ${data.max_players}`;
    document.getElementById('tick-rate').textContent = `${data.tick_hz} Hz`;
    document.getElementById('uptime-badge').textContent = `Uptime: ${data.uptime_secs}s`;

    const dbBadge = document.getElementById('db-badge');
    dbBadge.textContent = data.mariadb_connected ? 'MariaDB: متصل' : 'MariaDB: وضع الذاكرة';
    dbBadge.classList.toggle('ok', data.mariadb_connected);

    const luaBadge = document.getElementById('lua-badge');
    luaBadge.textContent = `Lua 5.4: ${data.lua_scripts.length} سكربت`;
    luaBadge.classList.toggle('ok', data.lua_scripts.length > 0);

    const tbody = document.getElementById('players-body');
    if (data.players.length === 0) {
      tbody.innerHTML = '<tr><td colspan="6" class="empty">لا يوجد لاعبون متصلون حالياً</td></tr>';
    } else {
      tbody.innerHTML = data.players.map(p => `
        <tr>
          <td data-label="الاسم">${escapeHtml(p.name)}</td>
          <td data-label="الحالة">${p.in_vehicle ? 'مركبة' : 'مشي'}${p.aiming ? ' • تصويب' : ''}</td>
          <td data-label="الإحداثيات" class="mono">${p.pos.x.toFixed(1)}, ${p.pos.y.toFixed(1)}, ${p.pos.z.toFixed(1)}</td>
          <td data-label="أقرب موقع">${escapeHtml(nearestLandmark(p.pos.x, p.pos.y))}</td>
          <td data-label="الاتجاه" class="mono">${p.heading.toFixed(0)}°</td>
          <td data-label="الصحة">${p.health.toFixed(0)}%</td>
        </tr>
      `).join('');
    }

    drawRadar(data.players);

    const scriptsList = document.getElementById('scripts-list');
    scriptsList.innerHTML = data.lua_scripts.length
      ? data.lua_scripts.map(s => `<li>${escapeHtml(s)}</li>`).join('')
      : '<li class="empty">لا توجد سكربتات</li>';
  } catch (e) {
    console.error('status fetch failed', e);
  }
}

function escapeHtml(str) {
  return String(str).replace(/[&<>"']/g, c => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
  }[c]));
}

loadLandmarks().then(refreshStatus);
setInterval(refreshStatus, 1000);
