(function () {
  var ALPHABET = /^[ABCDEFGHJKMNPQRSTUVWXYZ23456789]{6}$/;
  var code = (new URLSearchParams(location.search).get('c') || '').trim().toUpperCase();
  if (!ALPHABET.test(code)) {
    document.getElementById('bad').hidden = false;
    return;
  }
  document.getElementById('ok').hidden = false;
  document.title = 'Join jam ' + code + ' · bitchord';
  var list = document.getElementById('code');
  list.setAttribute('aria-label', 'Room code ' + code.split('').join(' '));
  code.split('').forEach(function (ch) {
    var li = document.createElement('li');
    li.textContent = ch;
    list.appendChild(li);
  });
  var app = 'bitchord://jam/' + code;
  var open = document.getElementById('open');
  open.href = app;
  open.addEventListener('click', function (e) { e.preventDefault(); location.href = app; });
  // bitchord is a Windows app; elsewhere an unknown scheme only shows an error.
  if (/Windows/i.test(navigator.userAgent)) location.href = app;
})();
