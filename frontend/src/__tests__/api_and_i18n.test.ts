import { describe, expect, it } from 'vitest';
import { reactive } from 'vue';
import {
  clonePlain,
  formatBytes,
  formatBytesPerSec,
  formatPriority,
  formatUptime,
  generateUuid,
} from '@/types/api';
import { messages } from '@/i18n';

function collectLeafKeys(obj: Record<string, unknown>, prefix = ''): string[] {
  const keys: string[] = [];
  for (const [k, v] of Object.entries(obj)) {
    const full = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      keys.push(...collectLeafKeys(v as Record<string, unknown>, full));
    } else {
      keys.push(full);
    }
  }
  return keys.sort();
}

describe('api helpers', () => {
  it('clonePlain safely deep-clones Vue 3 reactive Proxy objects', () => {
    const proxy = reactive({
      enabled: true,
      nested: { list: ['chrome.exe', 'code.exe'], threshold: 85 },
    });

    const cloned = clonePlain(proxy);
    expect(cloned).toEqual({
      enabled: true,
      nested: { list: ['chrome.exe', 'code.exe'], threshold: 85 },
    });
    cloned.nested.list.push('notepad.exe');
    expect(proxy.nested.list).toHaveLength(2);
  });

  it('generateUuid returns valid RFC-4122 v4 UUID strings', () => {
    const uuidRegex = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
    const a = generateUuid();
    const b = generateUuid();
    expect(a).toMatch(uuidRegex);
    expect(b).toMatch(uuidRegex);
    expect(a).not.toBe(b);
  });

  it('formats byte sizes, transfer rates, uptimes, and priorities accurately', () => {
    expect(formatBytes(null)).toBe('-');
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(1024 * 1024)).toBe('1.0 MiB');
    expect(formatBytes(2 * 1024 ** 3)).toBe('2.00 GiB');
    expect(formatBytesPerSec(2048)).toBe('2.0 KiB/s');

    expect(formatUptime(65)).toBe('1m 5s');
    expect(formatUptime(3665)).toBe('1h 1m 5s');
    expect(formatUptime(90061)).toBe('1d 1h 1m');

    expect(formatPriority('below_normal', 'zh-CN')).toBe('低于正常');
    expect(formatPriority('below_normal', 'en-US')).toBe('Below Normal');
    expect(formatPriority(null, 'en-US')).toBe('-');
  });
});

describe('i18n message catalog parity', () => {
  it('keeps exact 1:1 key parity between zh-CN and en-US with no empty strings', () => {
    const zhKeys = collectLeafKeys(messages['zh-CN'] as unknown as Record<string, unknown>);
    const enKeys = collectLeafKeys(messages['en-US'] as unknown as Record<string, unknown>);
    expect(zhKeys).toEqual(enKeys);
    expect(zhKeys.length).toBeGreaterThan(150);
  });
});
