import { defineCollection } from 'astro:content';
import { docsLoader } from '@astrojs/starlight/loaders';
import { docsSchema } from '@astrojs/starlight/schema';
import changelog from '../../CHANGELOG.md?raw';

export const collections = {
  docs: defineCollection({
    schema: docsSchema(),
    loader: {
      name: 'chasm-docs',
      async load(context) {
        await docsLoader().load(context);

        // Start at the first version heading to leave out the title and Unreleased.
        const id = 'changelog';
        const body = changelog.match(/^## v\d.*/ms)?.[0] ?? 'No releases yet.';
        const data = await context.parseData({
          id,
          data: { title: 'Changelog', description: 'What changed in each release of Chasm.' },
        });
        context.store.set({ id, data, body, rendered: await context.renderMarkdown(body) });
      },
    },
  }),
};
