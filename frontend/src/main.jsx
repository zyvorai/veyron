import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import App from './App.jsx';
import { reloadOnStaleChunk } from './staleChunks.js';
import './styles.css';
import './apple.css';
import './polish.css';

reloadOnStaleChunk();

createRoot(document.getElementById('root')).render(
  <StrictMode>
    <App />
  </StrictMode>
);
