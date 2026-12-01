import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import './styles/tokens.css';
import { MiniHudWindow } from './windows/MiniHudWindow';

const rootEl = document.getElementById('mini-hud-root');
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <MiniHudWindow />
    </StrictMode>,
  );
}
