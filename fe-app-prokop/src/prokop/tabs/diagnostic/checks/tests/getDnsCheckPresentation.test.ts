import { describe, expect, it } from 'vitest';
import { getDnsCheckPresentation } from '../getDnsCheckPresentation';

const baseDnsResult = {
  dns_type: 'udp' as const,
  dns_server: '77.88.8.8',
  dns_server_index: 0,
  dns_server_count: 1,
  dns_status: 1 as const,
  dns_on_router: 1 as const,
  bootstrap_dns_server: '77.88.8.8',
  bootstrap_dns_server_index: 0,
  bootstrap_dns_server_count: 1,
  bootstrap_dns_status: 1 as const,
  bootstrap_dns_required: 1 as const,
  dhcp_config_status: 0 as const,
  dont_touch_dhcp: 0 as const,
};

describe('getDnsCheckPresentation', () => {
  it('shows recovery progress for each DNS group without marking the active DNS as failed', () => {
    const base = { ...baseDnsResult, dhcp_config_status: 1 as const };
    expect(getDnsCheckPresentation(base).recoveryItems).toEqual([]);
    const progress = getDnsCheckPresentation({
      ...base,
      dns_server_count: 3,
      dns_server_index: 2,
      bootstrap_dns_server_count: 2,
      bootstrap_dns_server_index: 1,
      dns_recovery: {
        main: {
          candidate: 1,
          successes: 1,
          threshold: 3,
          reason: 'awaiting_recovery',
        },
        bootstrap: {
          candidate: 0,
          successes: 2,
          threshold: 3,
          reason: 'awaiting_recovery',
        },
      },
    });
    expect(progress.state).toBe('success');
    expect(progress.recoveryItems).toEqual([
      {
        state: 'neutral',
        key: 'Main DNS recovery',
        value: 'Priority 2 · Successful checks 1/3',
      },
      {
        state: 'neutral',
        key: 'Bootstrap DNS recovery',
        value: 'Priority 1 · Successful checks 2/3',
      },
    ]);
  });

  it('keeps manual DHCP mode as a warning instead of a DNS failure', () => {
    expect(
      getDnsCheckPresentation({
        ...baseDnsResult,
        dont_touch_dhcp: 1,
      }),
    ).toMatchObject({
      state: 'warning',
      description: 'Checks passed with manual DHCP',
      dhcpItemState: 'warning',
      dhcpItemKey: 'DHCP is managed manually',
    });
  });

  it('keeps a mismatched managed DHCP config as an error item', () => {
    expect(getDnsCheckPresentation(baseDnsResult)).toMatchObject({
      state: 'warning',
      description: 'Issues detected',
      dhcpItemState: 'error',
      dhcpItemKey: 'DHCP has DNS server',
    });
  });

  it('does not require Bootstrap DNS when the main DNS uses an IP address', () => {
    expect(
      getDnsCheckPresentation({
        ...baseDnsResult,
        bootstrap_dns_status: 0,
        bootstrap_dns_required: 0,
        dhcp_config_status: 1,
      }),
    ).toMatchObject({ state: 'success' });
  });

  // C8: an answer from an address without a DNS server.
  it('warns when plain DNS is intercepted on the way', () => {
    expect(
      getDnsCheckPresentation({
        ...baseDnsResult,
        dhcp_config_status: 1,
        dns_interception: 1,
      }),
    ).toMatchObject({
      state: 'warning',
      description: 'Checks passed, but plain DNS is intercepted on the way',
      intercepted: true,
    });
    expect(
      getDnsCheckPresentation({
        ...baseDnsResult,
        dhcp_config_status: 1,
        dns_interception: 0,
      }),
    ).toMatchObject({ state: 'success', intercepted: false });
  });
});
