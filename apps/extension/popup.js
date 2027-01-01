const $ = (id) => document.getElementById(id);
const t = (k) => chrome.i18n.getMessage(k);
const ask = (m) => chrome.runtime.sendMessage(m);

document.documentElement.lang = chrome.i18n.getUILanguage();

function button(id, text, m) {
  $(id).hidden = !text;
  $(id).textContent = text ? t(text) : '';
  $(id).onclick = async () => {
    $(id).disabled = true;
    const r = await ask(m);
    $(id).disabled = false;
    await draw(r?.why);
  };
}

/** `why`: what the last button could not do. */
async function draw(why) {
  const s = await ask({ do: 'state' });
  $('state').textContent = s.clio ? t(s.paused ? 'paused' : s.reached ? 'connected' : 'unreachable') : why ? t(why) : '';
  $('where').textContent = s.clio || s.here || '';
  $('help').textContent = s.clio ? '' : t(s.here ? 'connectHelp' : 'openClio');
  if (s.clio) {
    button('main', s.paused ? 'resume' : 'pause', { do: 'pause', on: !s.paused });
    button('other', 'disconnect', { do: 'disconnect' });
  } else {
    button('main', s.here && 'connect', { do: 'connect', origin: s.here });
    button('other');
  }
}
draw();
