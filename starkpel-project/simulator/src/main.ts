import { App, configFromLocation } from './app.ts';

const app = new App(configFromLocation(window.location));
app.start();
