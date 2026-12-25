// The device whose route is being looked into. It stays in this browser tab
// and never goes into a page link, which people share (#35).
const KEY = 'prokop.chosen-device';

export function rememberDevice(ip: string) {
  // A connection of the router itself has no device to choose.
  const device = /^(127\.|::1$)/.test(ip) ? '' : ip;
  try {
    window.sessionStorage.setItem(KEY, device);
  } catch (_error) {
    /* storage is blocked: choose the device on the page */
  }
}

export function rememberedDevice() {
  try {
    const ip = window.sessionStorage.getItem(KEY) || '';
    return /^[0-9a-f.:]{2,45}$/i.test(ip) ? ip : '';
  } catch (_error) {
    return '';
  }
}
