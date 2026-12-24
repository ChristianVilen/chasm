// @ts-check
import { readFileSync } from 'node:fs';
import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import { parse } from 'yaml';

/** @type {{ group: string, pages: string[] }[]} */
const groups = parse(readFileSync(new URL('./sidebar.yaml', import.meta.url), 'utf8'));

export default defineConfig({
  site: 'https://chasm.raine.dev',
  redirects: { '/': `/${groups[0].pages[0]}/` },
  vite: {
    server: { fs: { allow: ['.', '../assets'] } },
  },
  integrations: [
    starlight({
      title: 'Chasm',
      logo: {
        dark: '../assets/logo-dark.svg',
        light: '../assets/logo-light.svg',
        replacesTitle: true,
      },
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/raine/chasm' }],
      sidebar: groups.map(({ group, pages }) => ({ label: group, items: pages })),
      head: [
        { tag: 'script', attrs: { src: '/image-zoom.js', defer: true } },
        { tag: 'script', attrs: { src: '/still-loops.js', defer: true } },
      ],
      customCss: ['./src/styles/docs.css'],
      expressiveCode: {
        themes: ['github-dark', 'github-light'],
        useStarlightUiThemeColors: true,
        styleOverrides: {
          borderRadius: '8px',
          frames: { frameBoxShadowCssValue: 'none' },
        },
      },
    }),
  ],
});
