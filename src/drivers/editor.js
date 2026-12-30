function() {
    if (!this.isConnected || this.ownerDocument !== document || window !== top ||
        this.matches(':disabled') || this.readOnly ||
        !this.checkVisibility({checkOpacity:true, checkVisibilityCSS:true}) ||
        this.closest('[hidden],[inert],[aria-hidden=true],[aria-disabled=true],[aria-readonly=true]') ||
        !(this.isContentEditable || this.matches('textarea,input[type="text"],input[type="search"],input:not([type])'))) return null;
    const hints = [this.autocomplete, this.name, this.id, this.placeholder,
        this.getAttribute('aria-label'), this.getAttribute('aria-placeholder'),
        ...Array.from(this.labels || [], label => label.textContent)];
    if (/password|one-time-code|cc-|secret|passcode|otp|token|verification code/i.test(hints.join(' '))) return null;
    return this.value ?? this.innerText;
}
