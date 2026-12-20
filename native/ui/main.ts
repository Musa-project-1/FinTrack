import { mount } from 'svelte';
import './styles/desktop.css';
import DesktopApp from './DesktopApp.svelte';

const target = document.getElementById('native-app');
if (target) {
  mount(DesktopApp, { target });
}
