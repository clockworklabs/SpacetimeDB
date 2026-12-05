import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';
import { uploadData } from './scripts/uploadData.ts';

const gameData = (): Plugin => ({
  name: 'game-data',
  apply: (_, { command, mode }) => command === 'serve' && mode !== 'test',
  configureServer({ config }) {
    uploadData(config.env).then(
      count => config.logger.info(`Uploaded ${count} data files`),
      error => config.logger.error(`Data upload failed: ${error.message}`)
    );
  },
});

export default defineConfig({
  plugins: [react(), gameData()],
});
