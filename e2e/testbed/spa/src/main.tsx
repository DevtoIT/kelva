import { routes } from 'virtual:kelva/routes';
import { mount } from '@kelva/core';
import { Router } from '@kelva/router';

import './style.css';

mount(() => <Router routes={routes} />, '#app');
