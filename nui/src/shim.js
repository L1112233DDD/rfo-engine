(() => {
  const m = /^cfx-nui-(.+)$/.exec(location.hostname);
  if (!m) return;
  const resource = m[1];
  window.GetParentResourceName = () => resource;
  // Pages written for FiveM post to https://<resource>/<name>.
  const local = (url) => {
    try {
      const u = new URL(url, location.href);
      return u.protocol === 'https:' && u.host === resource ? '/__cb' + u.pathname : null;
    } catch { return null; }
  };
  const realFetch = window.fetch;
  window.fetch = (input, init) => {
    const to = local(input instanceof Request ? input.url : input);
    if (!to) return realFetch(input, init);
    return realFetch(input instanceof Request ? new Request(to, input) : to, init);
  };
  const open = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url, ...rest) {
    return open.call(this, method, local(url) || url, ...rest);
  };
})();
