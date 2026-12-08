import { Steps } from './RemedyPanel.jsx';
import { SETUP } from './setupSteps.js';

/** The commands that set up one missing integration. */
export function SetupSteps({ name, page = false }) {
  if (!SETUP[name]) return null;
  const steps = <Steps steps={[SETUP[name]]} />;
  return page ? <div className="page-pad">{steps}</div> : steps;
}
