(function (root) {
  'use strict';

  const BACKOFF_MS = [1500, 3000, 6000, 12000, 20000, 30000];

  class ByMeVpnAutoReconnect {
    constructor(options) {
      this.isEnabled = options.isEnabled;
      this.isConnected = options.isConnected;
      this.isBusy = options.isBusy;
      this.isEligible = options.isEligible;
      this.checkStatus = options.checkStatus;
      this.reconnect = options.reconnect;
      this.onRetry = options.onRetry || function () {};
      this.onStopped = options.onStopped || function () {};
      this.schedule = options.schedule || root.setTimeout.bind(root);
      this.cancelSchedule = options.cancelSchedule || root.clearTimeout.bind(root);
      this.timer = null;
      this.generation = 0;
      this.attempt = 0;
      this.active = false;
    }

    start() {
      if (this.active || !this.isEnabled() || !this.isEligible()) return false;
      this.active = true;
      this.attempt = 0;
      const generation = ++this.generation;
      this.scheduleNext(generation, BACKOFF_MS[0]);
      return true;
    }

    cancel(reason) {
      if (!this.active && this.timer === null) return false;
      this.generation += 1;
      if (this.timer !== null) this.cancelSchedule(this.timer);
      this.timer = null;
      this.active = false;
      this.onStopped(reason || 'cancelled');
      return true;
    }

    scheduleNext(generation, delay) {
      if (!this.active || generation !== this.generation) return;
      this.timer = this.schedule(() => {
        this.timer = null;
        return this.run(generation);
      }, delay);
    }

    async run(generation) {
      if (!this.active || generation !== this.generation) return;
      if (!this.isEnabled() || !this.isEligible()) {
        this.cancel('ineligible');
        return;
      }
      if (this.isConnected()) {
        this.cancel('connected');
        return;
      }
      if (this.isBusy()) {
        this.scheduleNext(generation, 1000);
        return;
      }

      try {
        await this.checkStatus();
      } catch (_) {
        // A temporary status failure is retried on the next bounded interval.
      }
      if (!this.active || generation !== this.generation) return;
      if (!this.isEnabled() || !this.isEligible()) {
        this.cancel('ineligible');
        return;
      }
      if (this.isConnected()) {
        this.cancel('connected');
        return;
      }
      if (this.isBusy()) {
        this.scheduleNext(generation, 1000);
        return;
      }

      const attempt = this.attempt + 1;
      this.onRetry(attempt);
      try {
        await this.reconnect();
      } catch (_) {
        // The regular VPN path owns error presentation and cleanup.
      }
      if (!this.active || generation !== this.generation) return;
      if (!this.isEnabled() || !this.isEligible()) {
        this.cancel('ineligible');
        return;
      }
      if (this.isConnected()) {
        this.cancel('connected');
        return;
      }

      this.attempt = attempt;
      const nextDelay = BACKOFF_MS[Math.min(this.attempt, BACKOFF_MS.length - 1)];
      this.scheduleNext(generation, nextDelay);
    }
  }

  root.ByMeVpnAutoReconnect = ByMeVpnAutoReconnect;
})(window);
