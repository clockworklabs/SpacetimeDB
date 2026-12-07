import { isAbsolute, relative } from 'node:path';
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';
import { DATA_DIR, uploadData } from './scripts/uploadData.ts';

const gameData = (): Plugin => ({
  name: 'game-data',
  apply: (_, { command, mode }) => command === 'serve' && mode !== 'test',
  configureServer({ config, watcher }) {
    if (config.env.VITE_UPLOAD_DATA === 'false') return;
    let busy = false;
    let pending = false;
    const sync = async () => {
      if (busy) {
        pending = true;
        return;
      }
      busy = true;
      try {
        do {
          pending = false;
          const uploaded = await uploadData(config.env);
          config.logger.info(`Uploaded ${uploaded}`);
        } while (pending);
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        config.logger.error(`Data upload failed: ${message}`);
      } finally {
        busy = false;
      }
    };
    void sync();
    watcher.add(DATA_DIR);
    // One save can fire several events.
    let wait: ReturnType<typeof setTimeout> | undefined;
    const onDataChange = (file: string) => {
      const rel = relative(DATA_DIR, file);
      if (!rel.startsWith('..') && !isAbsolute(rel) && file.endsWith('.ts')) {
        clearTimeout(wait);
        wait = setTimeout(sync, 100);
      }
    };
    watcher.on('change', onDataChange);
    watcher.on('add', onDataChange);
    watcher.on('unlink', onDataChange);
  },
});

export default defineConfig({
  plugins: [react(), gameData()],
});
