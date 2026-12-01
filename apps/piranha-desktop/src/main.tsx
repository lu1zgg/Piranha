import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import './styles/tokens.css';
import { MainWorkstation } from './windows/MainWorkstation';

const rootEl = document.getElementById('root');
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <MainWorkstation />
    </StrictMode>,
  );
}
