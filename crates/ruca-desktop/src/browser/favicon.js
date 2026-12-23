const cancel = new AbortController();
setTimeout(() => cancel.abort(), 10000);
const read = async (address) => {
  const answer = await fetch(address, { signal: cancel.signal });
  if (!answer.ok || !answer.body || /^text\/html/i.test(answer.headers.get("content-type") ?? "")) return null;
  const reader = answer.body.getReader();
  let text = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return text ? btoa(text) : null;
    if (text.length + value.length > LIMIT) {
      reader.cancel();
      return null;
    }
    for (let at = 0; at < value.length; at += 8192) {
      text += String.fromCharCode(...value.subarray(at, at + 8192));
    }
  }
};
const links = [...document.querySelectorAll('link[rel~="icon" i][href]')]
  .filter((link) => !link.media || matchMedia(link.media).matches)
  .map((link) => link.href)
  .filter((address) => /^(https?:|data:image\/)/i.test(address))
  .slice(0, 4);
// The site's own address also stands in for an icon another site does not share with scripts.
for (const address of [...links, new URL("/favicon.ico", location.origin).href]) {
  try {
    const icon = await read(address);
    if (icon) return icon;
  } catch {}
}
return null;
