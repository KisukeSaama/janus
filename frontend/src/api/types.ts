/**
 * The shapes the administration API answers with.
 *
 * Janus is deployed once per environment, so nothing here carries a DEV/PROD discriminator: which
 * environment you are looking at is which address you opened.
 */

export type AuthType =
  | 'NONE'
  | 'BEARER'
  | 'API_KEY_HEADER'
  | 'API_KEY_QUERY'
  | 'BASIC'
  | 'OAUTH2_CLIENT_CREDENTIALS'
  | 'HMAC_SIGNATURE';

/**
 * The account connection an API may offer beside whatever its application identity is. Null
 * throughout when it offers none. Deliberately not another AuthType: the two are set together, which
 * is what lets one API be one entry in the registry.
 */
export type ConnectionFields = {
  /** Where the person signs in and agrees. Its presence is what "offers a connection" means. */
  connectionAuthorizationUrl?: string;
  connectionTokenUrl?: string;
  connectionScopes?: string;
  connectionClientAuth?: TokenClientAuth;
};

/** How Janus proves who it is at an upstream token endpoint. Basic is what RFC 6749 requires. */
export type TokenClientAuth = 'BASIC' | 'POST';

/** The keyed hashes a signed request may use. */
export type SignatureAlgorithm = 'HMAC_SHA256' | 'HMAC_SHA512';

/** How a computed signature is written down. Each API simply decided; neither is more correct. */
export type SignatureEncoding = 'HEX' | 'BASE64';

/**
 * The settings that belong to a signed request, which is the one strategy whose shape differs per
 * API. Sent flat rather than nested, as the rest of the contract is.
 */
export type SignatureFields = {
  signatureAlgorithm?: SignatureAlgorithm;
  /** What gets signed: {method} {path} {query} {body} {timestamp} {timestamp_ms}, and literals. */
  signatureTemplate?: string;
  signatureEncoding?: SignatureEncoding;
  signatureHeader?: string;
  signatureParameter?: string;
  timestampHeader?: string;
  timestampParameter?: string;
};

export type Application = {
  id: string;
  name: string;
  description?: string;
  enabled: boolean;
  /** Browser origins allowed to present this service's tokens. Empty means any, and is the default. */
  allowedOrigins: string[];
  /** When the key currently in the application's hands was issued. Moves on every rotation. */
  apiKeyRotatedAt: string;
  /**
   * When the service last fetched its own key through the device grant. Null until it has: a service
   * registered by an assistant holds no usable key before then, since nobody was ever shown one.
   */
  enrolledAt?: string | null;
  /**
   * Its latest call through the gateway. Null when it never made one, which is what "never seen"
   * means. Only the list states it: the answer to a write leaves it out, and then nothing is
   * claimed either way until the list is read again.
   */
  lastCallAt?: string | null;
  /** Where it was registered: in this console, which showed its key once, or by an assistant over MCP. */
  createdVia?: 'console' | 'mcp';
  createdAt: string;
  updatedAt?: string;
};

export type Provider = {
  id: string;
  name: string;
  slug: string;
  baseUrl: string;
  enabled: boolean;
  /** Whether this destination lives on the local network. Only offered where the deployment allows it. */
  allowPrivateDestination: boolean;
  /** Whether Janus may reuse a response from this destination at all. */
  cacheEnabled: boolean;
  /** Freshness assumed when the upstream states none. Zero leaves the decision to it. */
  cacheTtlSeconds: number;
  /** Whether callers receive JSON whatever this destination answers in. */
  normalizeJson: boolean;
  /** Elements that must always be arrays once converted, comma-separated. */
  jsonArrayPaths?: string;
  /** Where its GraphQL endpoint lives, beneath the base address. Absent: not a GraphQL API. */
  graphqlPath?: string;
  /** Deepest nesting a document sent there may have. Zero, or absent, is no limit. */
  graphqlMaxDepth?: number;
  /** Most aliased fields one operation sent there may carry. Zero, or absent, is no limit. */
  graphqlMaxAliases?: number;
  /** Outbound ceiling for this destination, every caller combined. Zero is no ceiling. */
  rateLimitPerMinute: number;
  rateLimitBurst: number;
  authType: AuthType;
  headerName?: string;
  queryParameter?: string;
  tokenUrl?: string;
  tokenScopes?: string;
  tokenClientAuth?: TokenClientAuth;
  /** The header this API wants the client id on, beside the token obtained with it. */
  clientIdHeader?: string;
  /** Whether the signed-in account has provisioned its personal credential for this API. */
  activated: boolean;
  createdAt: string;
  updatedAt?: string;
} & SignatureFields &
  ConnectionFields;

/**
 * Why a probe ended the way it did, as the backend names it. `ANSWERED` is the only one that means
 * the destination is there; the rest each point at a different thing to go and look at.
 */
export type PingReason = 'ANSWERED' | 'TIMED_OUT' | 'UNRESOLVED' | 'TLS_FAILED' | 'BLOCKED' | 'UNREACHABLE';

/**
 * Whether a registered API answered just now. A status of 401 or 404 still counts as reachable: the
 * probe presents no credential and asks for no path, so anything but silence means somebody is home.
 */
export type ProviderPing = {
  reachable: boolean;
  /** What it answered, or 0 when nothing did. */
  status: number;
  millis: number;
  reason: PingReason;
};

export type ProviderPage = {
  content: Provider[];
  page: number;
  size: number;
  totalElements: number;
  totalPages: number;
};

export type Credential = {
  id: string;
  name: string;
  providerId: string;
  providerName: string;
  authType: AuthType;
  headerName?: string;
  queryParameter?: string;
  /** Where the application's own credentials are exchanged, for the strategy that exchanges them. */
  tokenUrl?: string;
  tokenScopes?: string;
  tokenClientAuth?: TokenClientAuth;
  clientIdHeader?: string;
  /** Whether the connection still needs an OAuth client of its own before anyone can be asked. */
  connectionAwaitingSecret?: boolean;
  /** Where the value lives, never the value. Absent for NONE, which stores none. */
  secretRef?: string;
  enabled: boolean;
  /**
   * Whether somebody still has to agree at the provider before this can be used. The one state that
   * turns a row into a button: it is fixed by a person, not by an edit.
   */
  awaitingAuthorization: boolean;
  /** When consent was last given, and whom the provider says it belongs to. */
  authorizedAt?: string;
  authorizedSubject?: string;
  /** When the upstream key stops working. Absent when no date was recorded for it. */
  expiresAt?: string;
  /**
   * Whether the gateway can use it. Anything but `ready` is a credential an assistant asked for and
   * nobody has provided yet: a secret to type, or an account to connect, on the console's provide
   * page. Absent from a server that predates requests, which only ever held ready ones.
   */
  status?: CredentialStatus;
  /** When an assistant asked for it. Null on a credential nobody requested. */
  requestedAt?: string | null;
  /** When the request lapses. Null on one not requested, and once the request has been answered. */
  requestExpiresAt?: string | null;
  /**
   * The name the assistant that asked calls itself. A claim, not an identity; omitted on anything an
   * assistant did not request.
   */
  requestedBy?: string;
  createdAt: string;
  updatedAt?: string;
} & SignatureFields &
  ConnectionFields;

export type CredentialStatus = 'ready' | 'awaiting_secret' | 'awaiting_connection' | 'expired';

export type Grant = {
  id: string;
  applicationId: string;
  applicationName: string;
  providerId: string;
  providerName: string;
  credentialId: string;
  credentialName: string;
  enabled: boolean;
  /** What this application may ask of this provider per minute. Zero is no ceiling. */
  rateLimitPerMinute: number;
  rateLimitBurst: number;
  /** The path this grant admits calls under. Absent is the whole destination. */
  pathPrefix?: string;
  /** The methods it admits. Empty is all of them. */
  methods: HttpMethod[];
  /** Whether it may speak for the connected account, rather than only as the service itself. */
  allowAccountIdentity: boolean;
  /** The GraphQL operation types it admits, at the API's GraphQL endpoint. Empty, or absent, is all. */
  graphqlOperations?: GraphQlOperation[];
  /** The GraphQL root fields its operations may select. Empty, or absent, is all of them. */
  graphqlRootFields?: string[];
  /** The latest call this service made to this API. Null when there was none. */
  lastCallAt?: string | null;
  createdAt: string;
  updatedAt?: string;
};

/** The methods the gateway forwards, in the order the console offers them. */
export const HTTP_METHODS = ['GET', 'HEAD', 'POST', 'PUT', 'PATCH', 'DELETE'] as const;

export type HttpMethod = (typeof HTTP_METHODS)[number];

/** The kinds of GraphQL operation a grant may admit, in the order the console offers them. */
export const GRAPHQL_OPERATIONS = ['QUERY', 'MUTATION', 'SUBSCRIPTION'] as const;

export type GraphQlOperation = (typeof GRAPHQL_OPERATIONS)[number];

export type Audit = {
  id: string;
  occurredAt: string;
  actorType: string;
  actorId?: string;
  /** The login of whoever made a change, or the name an assistant gave itself. */
  actorLabel?: string;
  /** The API a call went to, or a change was about. */
  providerId?: string;
  action: string;
  outcome: string;
  requestMethod?: string;
  requestPath?: string;
  statusCode?: number;
  detail?: string;
  /** How long a call took, end to end. Null on a change, and on calls recorded before it was measured. */
  durationMs?: number | null;
  correlationId: string;
};

/** Which half of the journal: calls through the gateway, or changes made in the console and by assistants. */
export type AuditKind = 'gateway' | 'admin';

/** Calls through the gateway over a window, counted by the server. */
export type AuditSummary = { calls: number; failed: number };

export type AuditPage = {
  content: Audit[];
  page: number;
  size: number;
  totalElements: number;
  totalPages: number;
};

/** What the gateway is currently holding on the callers' behalf, and who is refusing traffic. */
export type Traffic = {
  cache: {
    enabled: boolean;
    entries: number;
    bytes: number;
    maxEntries: number;
    maxBytes: number;
    stores: number;
    evictions: number;
    outcomes: Record<string, number>;
    hitRatio: number;
  };
  /** The registry reads behind authorisation, and how often one was answered from memory. */
  authorization: {
    enabled: boolean;
    providers: number;
    grants: number;
    hitRatio: number;
  };
  cooldowns: {
    providerId: string;
    providerName?: string;
    providerSlug?: string;
    until: string;
    status: number;
  }[];
};

/** Stages as the backend names them, in escalating order. */
export type ExpiryStage = 'NOTICE' | 'WARNING' | 'EXPIRED';

/**
 * One announcement. Most are raised by the daily expiry sweep, and carry the stage and the deadline
 * rather than a countdown, so a console left open overnight cannot keep claiming seven days when
 * there are six: the days are worked out where they are drawn.
 *
 * The others are alerts the onboarding flow raises about the owner's own records — a service asking
 * for a key again, a key delivered, a request for a secret that lapsed. They have no stage and no
 * deadline; they name the service or the credential concerned, and at most a non-secret detail such
 * as the address a key was delivered to.
 */
export type Notification = {
  id: string;
  /** Absent from a server that only ever raised expiries, which reads as one. */
  kind?: NotificationKind | (string & {});
  stage?: ExpiryStage;
  /** The backend's own reading of the stage or the alert; set on every item. */
  severity: NotificationSeverity | (string & {});
  credentialId?: string;
  credentialName?: string;
  providerName?: string;
  applicationId?: string;
  applicationName?: string;
  detail?: string;
  expiresAt?: string;
  createdAt: string;
  readAt?: string;
};

export type NotificationSeverity = 'INFO' | 'WARN' | 'CRITICAL';

export type NotificationKind =
  | 'CREDENTIAL_EXPIRY'
  | 'ENROLLMENT_REQUESTED_AGAIN'
  | 'ENROLLMENT_REPLAYED'
  | 'ENROLLMENT_DELIVERED'
  | 'ENROLLMENT_CONTESTED'
  | 'CREDENTIAL_REQUEST_EXPIRED'
  | 'MCP_GRANT_CEILING';

/** The feed carries its own unread count, so a badge costs no second request. */
export type NotificationFeed = { items: Notification[]; unread: number };

/** The one response that ever contains an API key, on registration and on rotation. */
export type IssuedApplication = { application: Application; apiKey: string };

/**
 * A service asking for its key at first boot (RFC 8628's device grant), as the person who approves
 * it reads it. Nothing here is a secret: the user code is what the service printed in its own log,
 * and the device code that would redeem the key never leaves the server.
 */
export type Enrollment = {
  id: string;
  applicationId: string;
  applicationName: string;
  status: EnrollmentStatus;
  requestedAt: string;
  expiresAt: string;
  /** Where the request came from and what it called itself: evidence, not identity. */
  requesterAddress: string | null;
  requesterAgent: string | null;
  /** Other requests waiting for the same service. Anything above zero is a race, and approval is refused. */
  otherPending: number;
  /** Whether this service already received a key once, which makes this a re-key rather than a first boot. */
  alreadyEnrolled: boolean;
};

/**
 * A key request still open on one of the account's services, as the console lists them. It carries
 * no code of any kind: the person types the one their service printed, on the approval page, and
 * that is the check that the request is theirs.
 */
export type PendingEnrollment = {
  applicationId: string;
  applicationName: string;
  status: 'pending' | 'approved';
  requestedAt: string;
  expiresAt: string;
  requesterAddress: string | null;
};

export type EnrollmentStatus = 'pending' | 'approved' | 'denied' | 'delivered' | 'expired';

/* ── What the console sends ────────────────────────────────────────────── */

export type ApplicationInput = {
  name: string;
  description?: string | null;
  enabled: boolean;
  /** Stated in full on every write, like route rules: the list is the statement, not a patch of it. */
  allowedOrigins: string[];
};

/**
 * What this deployment lets a destination be. Fixed at startup, so the console reads it once and
 * hides whatever is not on offer rather than letting somebody submit what the backend refuses.
 */
export type ProviderCapabilities = {
  privateDestinations: boolean;
};

/**
 * Deployment-wide settings, edited from the console by an administrator and read by everyone.
 * `keyRotationDays` is the age past which an application's key is flagged; zero never flags one.
 */
export type Settings = {
  keyRotationDays: number;
  updatedAt: string;
};

export type SettingsInput = Pick<Settings, 'keyRotationDays'>;

export type ProviderInput = {
  name: string;
  slug: string;
  baseUrl: string;
  enabled: boolean;
  allowPrivateDestination?: boolean;
  cacheEnabled?: boolean;
  cacheTtlSeconds?: number;
  normalizeJson?: boolean;
  jsonArrayPaths?: string | null;
  /** Sent on every save: omitted reads as "not a GraphQL API" and would clear it. */
  graphqlPath?: string | null;
  graphqlMaxDepth?: number;
  graphqlMaxAliases?: number;
  rateLimitPerMinute?: number;
  rateLimitBurst?: number;
  authType: AuthType;
  headerName?: string | null;
  queryParameter?: string | null;
  tokenUrl?: string | null;
  tokenScopes?: string | null;
  tokenClientAuth?: TokenClientAuth | null;
  clientIdHeader?: string | null;
  /** The signing recipe. Null on every other strategy, which is what clears it. */
  signatureAlgorithm?: SignatureAlgorithm | null;
  signatureTemplate?: string | null;
  signatureEncoding?: SignatureEncoding | null;
  signatureHeader?: string | null;
  signatureParameter?: string | null;
  timestampHeader?: string | null;
  timestampParameter?: string | null;
  /** The account connection, or null throughout when the API offers none. */
  connectionAuthorizationUrl?: string | null;
  connectionTokenUrl?: string | null;
  connectionScopes?: string | null;
  connectionClientAuth?: TokenClientAuth | null;
};

export type CredentialInput = {
  name: string;
  providerId: string;
  authType: AuthType;
  headerName?: string | null;
  queryParameter?: string | null;
  tokenUrl?: string | null;
  tokenScopes?: string | null;
  tokenClientAuth?: TokenClientAuth | null;
  clientIdHeader?: string | null;
  /**
   * The OAuth client the account connection exchanges with, when the API does not already store one
   * for the application itself. Left out whenever the two are the same client.
   */
  connectionSecret?: string | null;
  /** The signing recipe, repeated from the API that states it. Null on every other strategy. */
  signatureAlgorithm?: SignatureAlgorithm | null;
  signatureTemplate?: string | null;
  signatureEncoding?: SignatureEncoding | null;
  signatureHeader?: string | null;
  signatureParameter?: string | null;
  timestampHeader?: string | null;
  timestampParameter?: string | null;
  /** Sent on create, and on update only to replace what OpenBao already holds. */
  secret?: string | null;
  expiresAt?: string | null;
  enabled: boolean;
};

export type GrantInput = {
  applicationId: string;
  providerId: string;
  credentialId: string;
  enabled: boolean;
  rateLimitPerMinute?: number;
  rateLimitBurst?: number;
  /** Empty on both counts is the whole destination, which is what a grant has always meant. */
  pathPrefix?: string | null;
  methods?: HttpMethod[];
  /** Absent is yes, which is what every grant written before the question existed already does. */
  allowAccountIdentity?: boolean;
  /** Stated in full on every write, like the methods: omitted reads as "every one". */
  graphqlOperations?: GraphQlOperation[];
  graphqlRootFields?: string[];
};

/* ── Who may sign in ────────────────────────────────────────────────────── */

/**
 * Every role owns personal applications and credentials. Administrators also manage the shared API catalogue.
 */
export type AccountRole = 'SUPER_ADMIN' | 'ADMIN' | 'USER';

/**
 * How far a delegate may go in somebody else's workspace. Each level holds the ones before it:
 * a viewer reads, an editor also creates and changes (secrets included), a manager also deletes.
 */
export type DelegationLevel = 'VIEWER' | 'EDITOR' | 'MANAGER';

export const DELEGATION_LEVELS: readonly DelegationLevel[] = ['VIEWER', 'EDITOR', 'MANAGER'];

/** Another account's workspace, as somebody they let in sees it. */
export type Workspace = { id: string; username: string; displayName: string; level: DelegationLevel };

/**
 * The signed-in person, as the console needs to know them. `actingFor` is set while this session
 * works in somebody else's workspace: every record the console reads or writes is then theirs.
 */
export type Identity = { id: string; username: string; displayName: string; role: AccountRole; actingFor?: Workspace };

/** Somebody this account let into its workspace. */
export type Delegate = Workspace & { createdAt: string; updatedAt: string };

export type Delegations = { granted: Delegate[]; received: Workspace[] };

export type Account = {
  id: string;
  username: string;
  displayName: string;
  email: string;
  role: AccountRole;
  enabled: boolean;
  passwordChangedAt: string;
  /** Absent until they have signed in once. */
  lastSignedInAt?: string;
  createdAt: string;
  updatedAt?: string;
};

export type AccountInput = {
  /** Set once, at creation: it names the actor on every journal entry already written. */
  username: string;
  displayName: string;
  email: string;
  role: AccountRole;
  enabled: boolean;
  /** Blank on an update means "leave the current password alone". */
  password?: string | null;
  /** Sent only when somebody changes their own password, which is the one case that has to prove it. */
  currentPassword?: string | null;
};

/* ── AI assistants, over MCP ────────────────────────────────────────────── */

/**
 * One pending request from an MCP client to act as the signed-in account, as the consent screen reads
 * it. The name is whatever the client registered itself as, so it is a claim rather than an identity;
 * the redirect is the one thing Janus can vouch for, because that is where the code will be sent.
 */
export type McpAuthorization = {
  clientName: string;
  redirectUri: string;
  redirectHost: string;
  /** Whether the code goes back to a program on this machine rather than to a site somewhere else. */
  loopback: boolean;
  expiresAt: string;
  /**
   * What may be granted beyond the ordinary delegation, each one off unless the person ticks it.
   * Absent from a server that offers none, which reads the same as an empty list.
   */
  capabilities?: { name: McpCapability }[];
};

/**
 * A power an assistant holds only if the person said so at consent. `enroll` lets it approve a
 * service it registered itself receiving its key, within the limits the server enforces.
 */
export type McpCapability = 'enroll';

/** Where the browser goes next, approved or not: the client is owed an answer either way. */
export type McpDecision = { redirectUrl: string };

/** An assistant this account has let in, until it is revoked or its grant runs out. */
export type McpConnection = {
  id: string;
  clientName: string;
  createdAt: string;
  /** Null until it has made a call. */
  lastUsedAt: string | null;
  expiresAt: string;
  /** What the person ticked at consent beyond the delegation itself, in the consent screen's shape. */
  capabilities?: { name: McpCapability }[];
  /**
   * Whether its client said it can open a link for the person (MCP's URL elicitation), so a request
   * for a secret opens the provide page by itself instead of being passed on as text in the chat.
   */
  urlElicitation?: boolean;
};

export type McpServer = { url: string };

/** The coding agent's file, as the server writes it for one calling service. */
export type AgentFile = { fileName: string; content: string; apiCount: number };
