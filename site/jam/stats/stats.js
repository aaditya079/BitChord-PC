(function () {
  var API = 'https://ytm-rs-jam.grapedjuice.workers.dev/stats';
  var EVERY = 15000, DAYS = 30;
  var reduced = matchMedia('(prefers-reduced-motion: reduce)').matches;
  var $ = function (id) { return document.getElementById(id); };
  var shown = {}, fetchedAt = 0, since = null;

  function get(o, path) { return path.split('.').reduce(function (v, k) { return v == null ? v : v[k]; }, o); }
  function fmt(n, dec) { return n.toLocaleString('en-US', { minimumFractionDigits: dec, maximumFractionDigits: dec }); }

  // Spring toward the new value, like the number tickers on the home page.
  function animate(el, to, dec) {
    var key = el.dataset.k, from = shown[key] || 0;
    shown[key] = to;
    if (reduced || from === to) { el.textContent = fmt(to, dec); return; }
    var x = from, v = 0, last = performance.now();
    (function step(now) {
      var dt = Math.min(0.032, (now - last) / 1000); last = now;
      v += (-100 * (x - to) - 20 * v) * dt; x += v * dt;
      var done = Math.abs(x - to) < 0.02 && Math.abs(v) < 0.02;
      el.textContent = fmt(done ? to : Math.max(0, dec ? x : Math.round(x)), dec);
      if (!done) requestAnimationFrame(step);
    })(last);
  }

  function dayKey(d) { return d.toISOString().slice(0, 10); }
  function dayLabel(key) {
    return new Date(key + 'T00:00:00Z').toLocaleDateString(undefined, { month: 'short', day: 'numeric', timeZone: 'UTC' });
  }
  function plural(n, one) { return fmt(n, 0) + ' ' + one + (n === 1 ? '' : 's'); }

  function chart(daily, now) {
    var byDay = {};
    daily.forEach(function (d) { byDay[d.day] = d; });
    var days = [];
    for (var i = DAYS - 1; i >= 0; i--) {
      var key = dayKey(new Date(now - i * 864e5));
      days.push(byDay[key] || { day: key, rooms: 0, joins: 0, peak_listeners: 0 });
    }
    var max = Math.max(1, Math.max.apply(null, days.map(function (d) { return d.rooms; })));
    var bars = $('bars'), readout = $('readout');
    bars.textContent = '';
    days.forEach(function (d) {
      var desc = dayLabel(d.day) + ': ' + plural(d.rooms, 'room') + ', ' + plural(d.joins, 'join') + ', peak ' + fmt(d.peak_listeners, 0) + ' listening';
      var bar = document.createElement('div');
      bar.className = 'bar' + (d.rooms ? '' : ' is-zero');
      bar.tabIndex = 0;
      bar.setAttribute('role', 'listitem');
      bar.setAttribute('aria-label', desc);
      var fill = document.createElement('span');
      fill.style.height = (d.rooms / max * 100) + '%';
      bar.appendChild(fill);
      var show = function () { readout.textContent = desc; };
      bar.addEventListener('mouseenter', show);
      bar.addEventListener('focus', show);
      bars.appendChild(bar);
    });
    bars.onmouseleave = function () { readout.textContent = 'Last 30 days, UTC'; };
    $('axis-start').textContent = dayLabel(days[0].day);
    var table = $('table');
    table.textContent = '';
    var rows = days.slice().reverse().filter(function (d) { return (Number(d.rooms) || 0) || (Number(d.joins) || 0); });
    if (!rows.length) {
      var emptyRow = document.createElement('tr');
      var emptyCell = document.createElement('td');
      emptyCell.colSpan = 4;
      emptyCell.textContent = 'No jams yet.';
      emptyRow.appendChild(emptyCell);
      table.appendChild(emptyRow);
    } else {
      rows.forEach(function (d) {
        var tr = document.createElement('tr');
        [dayLabel(d.day), Number(d.rooms) || 0, Number(d.joins) || 0, Number(d.peak_listeners) || 0].forEach(function (val) {
          var td = document.createElement('td');
          td.textContent = String(val);
          tr.appendChild(td);
        });
        table.appendChild(tr);
      });
    }
  }

  function ago(ms) {
    var s = Math.round(ms / 1000);
    return s < 5 ? 'just now' : s < 60 ? s + 's ago' : Math.round(s / 60) + 'm ago';
  }
  function foot() {
    if (!fetchedAt) return;
    var started = since ? 'Counting since ' + new Date(since).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' }) + '. ' : '';
    $('foot').textContent = started + 'Updated ' + ago(Date.now() - fetchedAt) + ', refreshes every 15 seconds.';
  }

  function load() {
    fetch(API, { cache: 'no-store' }).then(function (r) {
      if (!r.ok) throw new Error(r.status);
      return r.json();
    }).then(function (s) {
      document.querySelectorAll('[data-k]').forEach(function (el) {
        animate(el, +get(s, el.dataset.k) || 0, +(el.dataset.dec || 0));
      });
      chart(s.daily || [], s.now || Date.now());
      since = s.since; fetchedAt = Date.now();
      var n = s.live.listeners;
      $('live').classList.toggle('is-off', !n);
      $('live-text').textContent = n ? plural(n, 'listener') + ' live' : 'Nobody jamming';
      $('err').hidden = true;
      foot();
    }).catch(function () {
      $('err').hidden = false;
      $('live').classList.add('is-off');
      $('live-text').textContent = 'Offline';
    });
  }

  load();
  setInterval(function () { if (!document.hidden) load(); }, EVERY);
  document.addEventListener('visibilitychange', function () { if (!document.hidden) load(); });
  setInterval(foot, 1000);
})();
