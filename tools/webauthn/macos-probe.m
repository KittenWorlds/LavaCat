// Compile-only SDK probe. No signing, entitlement or credential interaction.
#import <AuthenticationServices/AuthenticationServices.h>

API_AVAILABLE(macos(14.0))
void checkBrowserBindings(
    ASAuthorizationWebBrowserPublicKeyCredentialManager *manager,
    id<ASAuthorizationWebBrowserPlatformPublicKeyCredentialProvider> provider,
    ASPublicKeyCredentialClientData *client,
    NSData *userID
) {
    (void)[manager authorizationStateForPlatformCredentials];
    (void)[provider createCredentialRegistrationRequestWithClientData:client
                    name:@"test" userID:userID];
    (void)[provider createCredentialAssertionRequestWithClientData:client];
}
