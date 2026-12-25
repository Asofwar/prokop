import { asText } from '../../../helpers/asText';
import { rememberDevice, rememberedDevice } from '../../helpers/chosenDevice';

export type LoadDevices = () => Promise<Record<string, string>>;

// "Any device" plus the devices of the network. The choice is the one of
// this browser session, also when it was made in Monitoring.
export function initDeviceSelect(
  select: HTMLSelectElement | null,
  loadDevices: LoadDevices | undefined,
  onChange: () => void,
) {
  if (!select) return;
  const add = (ip: string, name: string) =>
    select.appendChild(
      E('option', { value: ip }, asText(name ? `${name} (${ip})` : ip)),
    );
  const chosen = rememberedDevice();
  if (chosen) {
    add(chosen, '');
    select.value = chosen;
  }
  select.onchange = () => {
    rememberDevice(select.value);
    onChange();
  };
  void loadDevices?.()
    .then((devices) => {
      for (const [ip, name] of Object.entries(devices || {})) {
        const known = Array.from(select.options).find((o) => o.value === ip);
        if (known) known.textContent = `${name || ip} (${ip})`;
        else add(ip, name || ip);
      }
    })
    .catch(() => {
      /* the selector keeps what it has */
    });
}
