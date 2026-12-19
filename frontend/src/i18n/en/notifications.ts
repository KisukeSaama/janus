/** Messages of the notifications bell: how serious, what happened to which object, and one link to act. */
export const notifications = {
  title: 'Notifications',
  bellUnread: 'Notifications, {unread}',
  'unread#one': '{count} unread',
  'unread#other': '{count} unread',
  markRead: 'Mark all read',
  empty: 'No notifications',
  error: 'Notifications could not be loaded.',
  dismiss: 'Dismiss: {name}',
  severity: {
    CRITICAL: 'Critical',
    WARN: 'Warning',
    INFO: 'Info',
  },
  expiry: {
    expired: 'The secret of {name} has expired',
    soon: 'The secret of {name} expires {when}',
  },
  kind: {
    ENROLLMENT_REQUESTED_AGAIN: '{name} asks for a key again',
    ENROLLMENT_CONTESTED: 'Several key requests are waiting for {name}',
    ENROLLMENT_REPLAYED: 'A used key code for {name} was presented again',
    ENROLLMENT_DELIVERED: '{name} collected its key',
    CREDENTIAL_REQUEST_EXPIRED: 'The secret request for {name} lapsed',
    MCP_GRANT_CEILING: 'An assistant reached its daily limit on new accesses',
  },
  body: {
    ENROLLMENT_REQUESTED_AGAIN: 'It already has one. Deny the request unless you reinstalled the service.',
    ENROLLMENT_CONTESTED: 'Deny those you do not recognise, then restart the service.',
    ENROLLMENT_REPLAYED: 'Something holds a copy of the code. Rotate the key if in doubt.',
    ENROLLMENT_DELIVERED: 'Rotate the key if this address is not one of yours.',
    CREDENTIAL_REQUEST_EXPIRED: 'Nobody typed it in time. Ask the assistant again if it is still needed.',
    MCP_GRANT_CEILING: 'Give further accesses from this console today.',
  },
  verb: {
    review: 'Review request',
    openApi: 'Open API',
    openAssistants: 'Open assistants',
  },
} as const;
